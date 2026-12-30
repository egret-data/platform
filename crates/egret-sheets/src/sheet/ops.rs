//! Cell ops on sheet-tab grids (S2 spec §6.3) and their exact inverses.
//!
//! `set`, `set_range`, `clear`, `format`, `resize` and `freeze` change one tab. The
//! reference-shifting ops (`set_all`, `copy`, `move`, `fill`, `insert_*`, `delete_*`) rewrite
//! formulas with [`shift`] (token level, IronCalc's lexer) and fill series with [`series`];
//! `move` and `insert_*`/`delete_*` rewrite the formulas of every sheet tab that point at them.
//!
//! Every applied op pushes the ops that undo it; the response's `inverse` is all of them in
//! reverse op order, so applying `inverse` through the same endpoint restores the previous
//! content byte for byte (same hash).

use std::collections::{BTreeMap, BTreeSet};

use crate::coedit::steps::{kind_of, LinkAction, ObjectAction, ObjectKind, Step};
use crate::dto::{
    Anchor, BorderSide, BordersPatch, CellOp, CellRange, ClearWhat, CopyMode, MergeMode,
    SheetObject, StylePatch,
};
use crate::extract::links;
use crate::sheet::charts::LineEdit;
use crate::sheet::content::{
    Grid, GridCell, StoredBorders, StyleAttrs, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, MAX_COLS,
    MAX_ROWS,
};
use crate::sheet::objects;
use crate::sheet::pivot_ops::{self, Pivots};
use crate::sheet::series;
use crate::sheet::shift::{self, Axis, Edit};
use crate::sheet::{borders, charts, merges};
use crate::sheet::{cond_ops, cond_rules};

/// Why op `index` could not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpFailure {
    /// `400 invalid_op { index, reason }`.
    Invalid { index: usize, reason: String },
    /// `400 invalid_op { index, reason, field }`: a value the field does not allow.
    Field {
        index: usize,
        field: String,
        reason: String,
    },
    /// `400 invalid_input { field }`: a rule or alternating colours that may not be stored (G7b).
    Input { field: String, reason: String },
    /// `400 merged_cell { index, reason }`: the op cuts through or writes into a merged area.
    Merged { index: usize, reason: String },
    /// `409 object_overlap { index, object, reason }` (C3, one shape for every cause): a merge
    /// would cut across a table or pivot, an input or an object's footprint would sit over one,
    /// or an object would land on filled or merged cells. `object` names the object in the way
    /// and is `None` when cells are.
    ObjectOverlap {
        index: usize,
        object: Option<String>,
        reason: String,
    },
}

/// Objects of every sheet tab, by host tab key (G2).
pub type ObjectMap = BTreeMap<String, Vec<SheetObject>>;

/// The tab an op targets: the path's tab unless the op names another.
pub fn op_tab<'a>(op: &'a CellOp, default_tab: &'a str) -> &'a str {
    let tab = match op {
        CellOp::Set { tab, .. }
        | CellOp::SetRange { tab, .. }
        | CellOp::SetAll { tab, .. }
        | CellOp::Copy { tab, .. }
        | CellOp::Move { tab, .. }
        | CellOp::Fill { tab, .. }
        | CellOp::Clear { tab, .. }
        | CellOp::Format { tab, .. }
        | CellOp::InsertRows { tab, .. }
        | CellOp::DeleteRows { tab, .. }
        | CellOp::InsertCols { tab, .. }
        | CellOp::DeleteCols { tab, .. }
        | CellOp::Resize { tab, .. }
        | CellOp::Freeze { tab, .. }
        | CellOp::Borders { tab, .. }
        | CellOp::Merge { tab, .. }
        | CellOp::Unmerge { tab, .. } => tab,
        CellOp::ObjectInsert { tab, .. }
        | CellOp::ObjectMove { tab, .. }
        | CellOp::ObjectOrder { tab, .. }
        | CellOp::ObjectResize { tab, .. }
        | CellOp::ObjectUpdate { tab, .. }
        | CellOp::ObjectDelete { tab, .. } => tab,
        CellOp::CommentAttach { tab, .. } | CellOp::PivotToggle { tab, .. } => tab,
        CellOp::ExtractUnlink { tab, .. } | CellOp::ExtractRelink { tab, .. } => tab,
        // G6: always on the path's sheet.
        CellOp::Extract { .. } | CellOp::ExtractUpdate { .. } | CellOp::Explode { .. } => {
            return default_tab
        }
        // On the workbook, not on a sheet.
        CellOp::TabInsert { .. }
        | CellOp::TabDuplicate { .. }
        | CellOp::TabRename { .. }
        | CellOp::TabMove { .. }
        | CellOp::TabDelete { .. }
        | CellOp::TabRestore { .. }
        | CellOp::ChartOwnSheet { .. }
        | CellOp::ChartMoveBack { .. } => return default_tab,
        CellOp::CondInsert { tab, .. }
        | CellOp::CondUpdate { tab, .. }
        | CellOp::CondDelete { tab, .. }
        | CellOp::CondMove { tab, .. }
        | CellOp::BandSet { tab, .. }
        | CellOp::BandDelete { tab, .. } => tab,
    };
    tab.as_deref().unwrap_or(default_tab)
}

fn area(r: &CellRange) -> u64 {
    (u64::from(r.r1.saturating_sub(r.r0)) + 1) * (u64::from(r.c1.saturating_sub(r.c0)) + 1)
}

/// Cells an op request writes, op by op.
pub fn cells_touched(ops: &[CellOp]) -> u64 {
    ops.iter()
        .map(|op| match op {
            CellOp::Set { .. } => 1,
            CellOp::SetRange { inputs, .. } => inputs.iter().map(|r| r.len() as u64).sum(),
            CellOp::SetAll { range, .. }
            | CellOp::Clear { range, .. }
            | CellOp::Format { range, .. }
            | CellOp::Merge { range, .. }
            | CellOp::Unmerge { range, .. } => area(range),
            // `none` also clears the facing sides of the cells just outside the range.
            CellOp::Borders { range, preset, .. } => area(&borders::footprint(range, *preset)),
            CellOp::Copy { dst, .. } | CellOp::Fill { dst, .. } => area(dst),
            CellOp::Move { src, .. } => area(&src.range) * 2,
            // One per row or column: the cells they shift are the tab's filled cells, which
            // the 200,000 filled-cell cap bounds; counting whole lines would refuse inserting
            // two columns.
            CellOp::InsertRows { count, .. }
            | CellOp::DeleteRows { count, .. }
            | CellOp::InsertCols { count, .. }
            | CellOp::DeleteCols { count, .. } => u64::from(*count),
            CellOp::Resize { .. } | CellOp::Freeze { .. } => 0,
            // Objects hold no cells (G2): they count as ops, not as cells touched.
            CellOp::ObjectInsert { .. }
            | CellOp::ObjectMove { .. }
            | CellOp::ObjectOrder { .. }
            | CellOp::ObjectResize { .. }
            | CellOp::ObjectUpdate { .. }
            | CellOp::ObjectDelete { .. }
            | CellOp::PivotToggle { .. } => 0,
            // S5 B6: places of comment threads, no cells.
            CellOp::CommentAttach { .. } => 0,
            // G6: capped by `extract::MAX_CELLS` once the rows are read.
            CellOp::Extract { .. }
            | CellOp::ExtractUpdate { .. }
            | CellOp::ExtractUnlink { .. }
            | CellOp::ExtractRelink { .. }
            | CellOp::Explode { .. } => 0,
            // G7b: rules and alternating colours change no cell.
            CellOp::CondInsert { .. }
            | CellOp::CondUpdate { .. }
            | CellOp::CondDelete { .. }
            | CellOp::CondMove { .. }
            | CellOp::BandSet { .. }
            | CellOp::BandDelete { .. } => 0,
            // Whole sheets: what they hold is bounded by the filled-cell cap.
            CellOp::TabInsert { .. }
            | CellOp::TabDuplicate { .. }
            | CellOp::TabRename { .. }
            | CellOp::TabMove { .. }
            | CellOp::TabDelete { .. }
            | CellOp::TabRestore { .. }
            | CellOp::ChartOwnSheet { .. }
            | CellOp::ChartMoveBack { .. } => 0,
        })
        .sum()
}

/// Cells an op request covers, for the 100,000-cells-per-request limit (spec §6.2). A cell that
/// several ops write counts once, so an undo that clears a block, puts its styles back and then
/// its values is as large as the block; ops that write the same cells over and over count by
/// their work instead ([`MOST_PASSES`]).
pub fn cells_covered(ops: &[CellOp]) -> u64 {
    let work = cells_touched(ops);
    if ops.len() < 2 {
        return work;
    }
    let mut areas: BTreeMap<&str, Vec<CellRange>> = BTreeMap::new();
    let mut rest = 0;
    for op in ops {
        let area = match op {
            CellOp::SetRange { r, c, inputs, .. } => {
                let width = inputs.first().map_or(0, Vec::len);
                (width > 0 && inputs.iter().all(|row| row.len() == width)).then(|| CellRange {
                    r0: *r,
                    c0: *c,
                    r1: r.saturating_add(inputs.len() as u32 - 1),
                    c1: c.saturating_add(width as u32 - 1),
                })
            }
            CellOp::SetAll { range, .. }
            | CellOp::Clear { range, .. }
            | CellOp::Format { range, .. }
            | CellOp::Merge { range, .. }
            | CellOp::Unmerge { range, .. } => {
                (range.r0 <= range.r1 && range.c0 <= range.c1).then_some(*range)
            }
            _ => None,
        };
        match area {
            Some(a) => areas.entry(op_tab(op, "")).or_default().push(a),
            None => rest += cells_touched(std::slice::from_ref(op)),
        }
    }
    let distinct: u64 = areas
        .values()
        .map(|a| crate::sheet::shift::covered(a))
        .sum();
    (distinct + rest).max(work.div_ceil(MOST_PASSES)).min(work)
}

/// How often one request may write every cell it is allowed to touch: the undo of an extract's
/// update clears the block, resets it, styles it and writes it, at most.
const MOST_PASSES: u64 = 5;

/// Whether `op` edits a sheet object rather than cells (G2).
pub fn is_object_op(op: &CellOp) -> bool {
    matches!(
        op,
        CellOp::ObjectInsert { .. }
            | CellOp::ObjectMove { .. }
            | CellOp::ObjectOrder { .. }
            | CellOp::ObjectResize { .. }
            | CellOp::ObjectUpdate { .. }
            | CellOp::ObjectDelete { .. }
            | CellOp::PivotToggle { .. }
    )
}

/// What applying a list of ops did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Ops that restore the previous state, in the order to apply them.
    pub inverse: Vec<CellOp>,
    /// Cells whose input or style may have changed, per tab key.
    pub touched: BTreeMap<String, BTreeSet<(u32, u32)>>,
    /// Tabs whose content changed in any way (cells, sizes, frozen panes).
    pub tabs: BTreeSet<String>,
    /// Tabs whose merged areas differ from before the ops (G7a).
    pub merges: BTreeSet<String>,
    /// Sheet tabs whose objects changed (G2): the response carries their full lists.
    pub object_tabs: BTreeSet<String>,
    /// How many object ops applied (the audit's `objects_changed`).
    pub objects_changed: usize,
    /// What the ops did to rules and alternating colours (G7b).
    pub cond: cond_ops::Changes,
    /// Copies that pasted a pivot's values (G4): data pastes, as those from a data tab are.
    pub pivot_pastes: Vec<PivotPaste>,
    /// What each op changed, for co-editing steps (T2): one entry per op that did something.
    /// Recorded as the ops run; `coedit::steps::steps_of` turns it into `Step`s only when
    /// co-editing is on, so a normal write pays no more than a small record per op.
    pub changes: Vec<crate::coedit::steps::OpChange>,
    /// The change of the op being applied (moved into `changes` by [`Applied::end_op`]).
    pub(crate) cur: crate::coedit::steps::OpChange,
}

impl Applied {
    pub(crate) fn begin_op(&mut self, index: usize) {
        self.cur = crate::coedit::steps::OpChange::new(index);
    }

    pub(crate) fn end_op(&mut self) {
        let cur = std::mem::take(&mut self.cur);
        if !cur.is_empty() {
            self.changes.push(cur);
        }
    }
}

/// Values of a pivot that op `index` pasted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotPaste {
    pub index: usize,
    /// Key of the sheet they went to.
    pub tab: String,
    /// Object id of the pivot.
    pub pivot: String,
    pub cells: u64,
}

pub(super) fn invalid(index: usize, reason: impl Into<String>) -> OpFailure {
    OpFailure::Invalid {
        index,
        reason: reason.into(),
    }
}

fn check_cell(index: usize, r: u32, c: u32) -> Result<(), OpFailure> {
    if r >= MAX_ROWS || c >= MAX_COLS {
        return Err(invalid(
            index,
            format!("Cell ({r}, {c}) is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        ));
    }
    Ok(())
}

fn check_range(index: usize, r: &CellRange) -> Result<(), OpFailure> {
    if r.r0 > r.r1 || r.c0 > r.c1 {
        return Err(invalid(index, "The range ends before it starts"));
    }
    check_cell(index, r.r1, r.c1)
}

fn full_patch(s: &StyleAttrs) -> StylePatch {
    let b = &s.borders;
    StylePatch {
        num_fmt: Some(s.num_fmt.clone()),
        b: Some(Some(s.b)),
        i: Some(Some(s.i)),
        u: Some(Some(s.u)),
        h: Some(s.halign()),
        font: Some(s.font.clone()),
        size: Some(s.size.map(serde_json::Value::from)),
        color: Some(s.color.clone()),
        fill: Some(s.fill.clone()),
        strike: Some(Some(s.strike)),
        v: Some(s.v),
        wrap: Some(s.wrap),
        borders: Some((!b.is_empty()).then(|| BordersPatch {
            top: Some(b.top.clone()),
            right: Some(b.right.clone()),
            bottom: Some(b.bottom.clone()),
            left: Some(b.left.clone()),
        })),
    }
}

/// Font families a cell may use (spec §12.3).
pub const FONTS: &[&str] = &[
    "Inter",
    "Arial",
    "Calibri",
    "Courier New",
    "Georgia",
    "Roboto Mono",
    "Times New Roman",
    "Verdana",
];
const FONT_REASON: &str = "Pick a font from the list: Inter, Arial, Calibri, Courier New, \
                           Georgia, Roboto Mono, Times New Roman or Verdana.";
const SIZE_REASON: &str = "Font size must be a whole number from 6 to 72.";
const COLOR_REASON: &str = "Text colour must be a hex colour such as #1f2937.";
const FILL_REASON: &str = "Fill colour must be a hex colour such as #fde68a.";
const NUM_FMT_REASON: &str =
    "Number format must be at most 100 characters, with no control characters.";
/// The longest custom number format, in characters.
pub const MAX_NUM_FMT: usize = 100;
const BORDER_COLOR_REASON: &str = "Border colour must be a hex colour such as #000000.";

fn is_hex(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// A font size from a patch: a whole number from 6 to 72.
fn font_size(v: &serde_json::Value) -> Option<u8> {
    v.as_u64()
        .filter(|n| (6..=72).contains(n))
        .and_then(|n| u8::try_from(n).ok())
}

fn field_failure(index: usize, field: String, reason: &str) -> OpFailure {
    OpFailure::Field {
        index,
        field,
        reason: reason.to_string(),
    }
}

/// Check a border side's colour; `at` is its field path inside op `index`.
fn validate_side(index: usize, at: &str, side: &BorderSide) -> Result<(), OpFailure> {
    if is_hex(&side.color) {
        Ok(())
    } else {
        Err(field_failure(
            index,
            format!("ops[{index}].{at}.color"),
            BORDER_COLOR_REASON,
        ))
    }
}

/// Check a style patch's values (G7a table in the plan's Global Constraints): an unknown font,
/// a size outside 6–72, or a colour that is not `#rrggbb` names its field `ops[i].style.<field>`.
pub fn validate_patch(index: usize, p: &StylePatch) -> Result<(), OpFailure> {
    let bad = |field: &str, reason: &str| {
        Err(field_failure(
            index,
            format!("ops[{index}].style.{field}"),
            reason,
        ))
    };
    if let Some(Some(f)) = &p.font {
        if !FONTS.contains(&f.as_str()) {
            return bad("font", FONT_REASON);
        }
    }
    if let Some(Some(v)) = &p.size {
        if font_size(v).is_none() {
            return bad("size", SIZE_REASON);
        }
    }
    if let Some(Some(f)) = &p.num_fmt {
        if f.chars().count() > MAX_NUM_FMT || f.chars().any(char::is_control) {
            return bad("num_fmt", NUM_FMT_REASON);
        }
    }
    if let Some(Some(c)) = &p.color {
        if !is_hex(c) {
            return bad("color", COLOR_REASON);
        }
    }
    if let Some(Some(c)) = &p.fill {
        if !is_hex(c) {
            return bad("fill", FILL_REASON);
        }
    }
    if let Some(Some(b)) = &p.borders {
        for (name, side) in [
            ("top", &b.top),
            ("right", &b.right),
            ("bottom", &b.bottom),
            ("left", &b.left),
        ] {
            if let Some(Some(side)) = side {
                validate_side(index, &format!("style.borders.{name}"), side)?;
            }
        }
    }
    Ok(())
}

/// The rules of an object's `styles`; the field path and a sentence when one is broken.
pub fn check_object_styles(object: &SheetObject) -> Result<(), (String, String)> {
    if let SheetObject::Pivot { styles, .. } = object {
        for (i, s) in styles.iter().enumerate() {
            if let Err(OpFailure::Field { field, reason, .. }) = validate_patch(0, &s.style) {
                return Err((format!("styles[{i}].{field}"), reason));
            }
        }
    }
    check_table_styles(object)
}

/// The rules of a table's `styles` (G3 C2, A7): its patches take fill, font, colour and
/// alignment only (`borders` and `num_fmt` are refused: the frame is `outline`, the number
/// format lives on the column), values pass the same checks as a `format` op, and a column
/// entry names a column the table lists. Returns the field path and a sentence.
pub fn check_table_styles(object: &SheetObject) -> Result<(), (String, String)> {
    cond_rules::check_object(object)?;
    let SheetObject::Table {
        styles: Some(styles),
        columns,
        calculated,
        ..
    } = object
    else {
        return Ok(());
    };
    let one = |at: String, p: &StylePatch| -> Result<(), (String, String)> {
        if p.borders.is_some() {
            return Err((
                format!("{at}.borders"),
                "A table's frame is `outline`; borders are not part of a style patch".into(),
            ));
        }
        if p.num_fmt.is_some() {
            return Err((
                format!("{at}.num_fmt"),
                "A number format belongs to the column, not to a style patch".into(),
            ));
        }
        match validate_patch(0, p) {
            Ok(()) => Ok(()),
            Err(OpFailure::Field { field, reason, .. }) => Err((
                format!("{at}.{}", field.rsplit('.').next().unwrap_or(&field)),
                reason,
            )),
            Err(_) => Ok(()),
        }
    };
    if let Some(p) = &styles.header {
        one("styles.header".into(), p)?;
    }
    if let Some(p) = &styles.body {
        one("styles.body".into(), p)?;
    }
    for (id, p) in &styles.columns {
        let known = columns.iter().any(|c| &c.id == id) || calculated.iter().any(|c| &c.id == id);
        if !known {
            return Err((
                format!("styles.columns.{id}"),
                format!("The table has no column `{id}`"),
            ));
        }
        one(format!("styles.columns.{id}"), p)?;
    }
    if let Some(side) = &styles.outline {
        if !is_hex(&side.color) {
            return Err(("styles.outline.color".into(), BORDER_COLOR_REASON.into()));
        }
    }
    Ok(())
}

/// A border side as stored: its colour lower-case.
fn stored_side(side: &Option<BorderSide>) -> Option<BorderSide> {
    side.as_ref().map(|s| BorderSide {
        style: s.style,
        color: s.color.to_ascii_lowercase(),
    })
}

fn apply_borders(b: &mut StoredBorders, p: &BordersPatch) {
    for (slot, v) in [
        (&mut b.top, &p.top),
        (&mut b.right, &p.right),
        (&mut b.bottom, &p.bottom),
        (&mut b.left, &p.left),
    ] {
        if let Some(v) = v {
            *slot = stored_side(v);
        }
    }
}

pub(super) fn apply_patch(s: &mut StyleAttrs, p: &StylePatch) {
    if let Some(v) = &p.num_fmt {
        s.num_fmt = v.clone();
    }
    if let Some(v) = p.b {
        s.b = v.unwrap_or(false);
    }
    if let Some(v) = p.i {
        s.i = v.unwrap_or(false);
    }
    if let Some(v) = p.u {
        s.u = v.unwrap_or(false);
    }
    if let Some(v) = p.h {
        s.h = StyleAttrs::h_code(v);
    }
    if let Some(v) = &p.font {
        s.font = v.clone();
    }
    if let Some(v) = &p.size {
        // Validated first; a value that slipped through resets rather than guessing.
        s.size = v.as_ref().and_then(font_size);
    }
    if let Some(v) = &p.color {
        s.color = v.as_ref().map(|c| c.to_ascii_lowercase());
    }
    if let Some(v) = &p.fill {
        s.fill = v.as_ref().map(|c| c.to_ascii_lowercase());
    }
    if let Some(v) = p.strike {
        s.strike = v.unwrap_or(false);
    }
    if let Some(v) = p.v {
        s.v = v;
    }
    if let Some(v) = p.wrap {
        s.wrap = v;
    }
    match &p.borders {
        None => {}
        Some(None) => s.borders = StoredBorders::default(),
        Some(Some(b)) => apply_borders(&mut s.borders, b),
    }
}

/// Apply `patch` over `range`: existing cells take it; empty cells get a style only if the
/// patched default is not the default.
fn patch_range(
    grid: &mut Grid,
    key: &str,
    range: &CellRange,
    patch: &StylePatch,
    applied: &mut Applied,
) {
    let mut patched_default = StyleAttrs::default();
    apply_patch(&mut patched_default, patch);
    for r in range.r0..=range.r1 {
        for c in range.c0..=range.c1 {
            match grid.cells.get_mut(&(r, c)) {
                Some(cell) => {
                    apply_patch(&mut cell.style, patch);
                    if cell.input.is_empty() && cell.style.is_default() {
                        grid.cells.remove(&(r, c));
                    }
                    touch(applied, key, (r, c));
                }
                None if !patched_default.is_default() => {
                    grid.cells.insert(
                        (r, c),
                        GridCell {
                            input: String::new(),
                            style: patched_default.clone(),
                        },
                    );
                    touch(applied, key, (r, c));
                }
                None => {}
            }
        }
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

/// Ops that put back the styles of `range` as they are now: one reset of the whole range to the
/// default (every field explicit, `null` resets), then each area of one other style.
pub(crate) fn style_restore(tab: &str, grid: &Grid, range: &CellRange) -> Vec<CellOp> {
    let mut out = vec![CellOp::Format {
        tab: Some(tab.to_string()),
        range: *range,
        style: full_patch(&StyleAttrs::default()),
    }];
    out.extend(
        grid.style_areas(range)
            .into_iter()
            .map(|(range, style)| CellOp::Format {
                tab: Some(tab.to_string()),
                range,
                style: full_patch(style),
            }),
    );
    out
}

/// Inputs of `range` as they are now (`""` where empty), as one `set_range`.
fn input_restore(tab: &str, grid: &Grid, range: &CellRange) -> CellOp {
    let inputs = (range.r0..=range.r1)
        .map(|r| {
            (range.c0..=range.c1)
                .map(|c| {
                    grid.cells
                        .get(&(r, c))
                        .map(|x| x.input.clone())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    CellOp::SetRange {
        tab: Some(tab.to_string()),
        r: range.r0,
        c: range.c0,
        inputs,
        from_data_tab: None,
    }
}

fn set_input(grid: &mut Grid, r: u32, c: u32, input: &str) {
    let cell = grid.cells.entry((r, c)).or_default();
    cell.input = input.to_string();
    if cell.input.is_empty() && cell.style.is_default() {
        grid.cells.remove(&(r, c));
    }
}

fn hidden_failure(index: usize, m: &CellRange, r: u32, c: u32) -> OpFailure {
    OpFailure::Merged {
        index,
        reason: format!(
            "{} is inside the merged area {}. Type in {} instead.",
            merges::a1_cell(r, c),
            merges::a1(m),
            merges::a1_cell(m.r0, m.c0)
        ),
    }
}

/// Refuse op `index` if a hidden cell of a merge, inside `area`, gets (or holds) a non-empty
/// input: `filled(r, c)` says whether it does. Empty inputs are fine.
fn refuse_hidden(
    index: usize,
    merges: &[CellRange],
    area: &CellRange,
    filled: impl Fn(u32, u32) -> bool,
) -> Result<(), OpFailure> {
    for m in merges.iter().filter(|m| merges::intersects(m, area)) {
        for r in m.r0.max(area.r0)..=m.r1.min(area.r1) {
            for c in m.c0.max(area.c0)..=m.c1.min(area.c1) {
                if (r, c) != (m.r0, m.c0) && filled(r, c) {
                    return Err(hidden_failure(index, m, r, c));
                }
            }
        }
    }
    Ok(())
}

/// Refuse op `index` if `area` cuts through part of a merge; `verb` names the op.
fn refuse_partial(
    index: usize,
    merges: &[CellRange],
    area: &CellRange,
    verb: &str,
) -> Result<(), OpFailure> {
    match merges::partial_overlap(merges, area) {
        Some(m) => Err(OpFailure::Merged {
            index,
            reason: format!(
                "You can't {verb} across part of a merged area ({}).",
                merges::a1(m)
            ),
        }),
        None => Ok(()),
    }
}

fn has_input(grid: &Grid, r: u32, c: u32) -> bool {
    grid.cells.get(&(r, c)).is_some_and(|x| !x.input.is_empty())
}

/// Clear the inputs of the hidden cells of `areas` (merges just made).
fn clear_hidden(grid: &mut Grid, areas: &[CellRange], mut touched: impl FnMut((u32, u32))) {
    for a in areas {
        for k in cells_in(grid, a) {
            if k != (a.r0, a.c0) && has_input(grid, k.0, k.1) {
                set_input(grid, k.0, k.1, "");
                touched(k);
            }
        }
    }
}

fn unmerge_op(tab: &str, range: CellRange) -> CellOp {
    CellOp::Unmerge {
        tab: Some(tab.to_string()),
        range,
    }
}

fn merge_op(tab: &str, range: CellRange) -> CellOp {
    CellOp::Merge {
        tab: Some(tab.to_string()),
        range,
        mode: MergeMode::All,
    }
}

fn parse_sizes(
    index: usize,
    what: &str,
    sizes: &BTreeMap<String, u32>,
    max: u32,
) -> Result<Vec<(u32, u32)>, OpFailure> {
    sizes
        .iter()
        .map(|(k, v)| {
            let i: u32 = k
                .parse()
                .map_err(|_| invalid(index, format!("{what} key `{k}` is not an index")))?;
            if i >= max {
                return Err(invalid(
                    index,
                    format!("{what} index {i} is outside the sheet"),
                ));
            }
            if *v > 2000 {
                return Err(invalid(index, format!("{what} size {v} is over 2000 px")));
            }
            Ok((i, *v))
        })
        .collect()
}

/// What ops need besides the grids.
#[derive(Debug, Clone, Copy)]
pub struct Env<'a> {
    /// Keys of data tabs, refused with "This is a data tab".
    pub data_tabs: &'a BTreeSet<String>,
    /// Tab key → tab name for every tab: ops name keys, formulas name tabs.
    pub names: &'a BTreeMap<String, String>,
    /// Computed values of the formula cells that `copy` with `mode: values` reads, as inputs to
    /// paste, by tab key then (r, c). See [`value_sources`].
    pub values: &'a BTreeMap<String, BTreeMap<(u32, u32), String>>,
    /// Rows a sheet tab may use (`sheets.max_sheet_rows`, at most [`MAX_ROWS`]). An op that
    /// makes a tab's last used row reach it, or adds a cell past it, is refused; existing
    /// cells of a tab already past a lowered limit can still be edited, moved or cleared.
    pub max_rows: u32,
    /// Tab key → more footprints (name, range) a merge may not cut across, besides the sheet's
    /// own objects, which [`apply_in`] reads live from its `objects`. The route passes none.
    pub footprints: &'a BTreeMap<String, Vec<(String, CellRange)>>,
    /// The pivots as the requester sees them (G4).
    pub pivots: &'a Pivots,
}

/// Ranges whose computed values `copy` with `mode: values` pastes: (tab key, range).
pub fn value_sources(ops: &[CellOp]) -> Vec<(String, CellRange)> {
    ops.iter()
        .filter_map(|op| match op {
            CellOp::Copy {
                src,
                mode: CopyMode::Values,
                ..
            } => Some((src.tab.clone(), src.range)),
            _ => None,
        })
        .collect()
}

/// Ranges with the pivots whose cells `copy` pastes. A copy after an op that moves a pivot can read
/// any part of any of them: then every sheet of `tabs`, whole.
pub fn pivot_sources(ops: &[CellOp], tabs: &BTreeMap<String, String>) -> Vec<(String, CellRange)> {
    let mut out = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let CellOp::Copy { src, mode, .. } = op else {
            continue;
        };
        if *mode == CopyMode::Formats {
            continue;
        }
        if moves_layout(&ops[..i]) {
            let whole = CellRange {
                r0: 0,
                c0: 0,
                r1: MAX_ROWS - 1,
                c1: MAX_COLS - 1,
            };
            return tabs.keys().map(|t| (t.clone(), whole)).collect();
        }
        out.push((src.tab.clone(), src.range));
    }
    out
}

/// [`apply_in`] where every tab is named as its key and no computed values are known.
pub fn apply(
    grids: &mut BTreeMap<String, &mut Grid>,
    data_tabs: &BTreeSet<String>,
    default_tab: &str,
    ops: &[CellOp],
) -> Result<Applied, OpFailure> {
    let mut objects = ObjectMap::new();
    let names: BTreeMap<String, String> = grids.keys().map(|k| (k.clone(), k.clone())).collect();
    let values = BTreeMap::new();
    let footprints = BTreeMap::new();
    let env = Env {
        data_tabs,
        names: &names,
        values: &values,
        max_rows: MAX_ROWS,
        footprints: &footprints,
        pivots: Pivots::none(),
    };
    apply_in(grids, &env, default_tab, ops, &mut objects)
}

/// Whether table `id` is in the workbook, or comes back in this request.
fn has_table(env: &Env<'_>, objects: &ObjectMap, ops: &[CellOp], id: &str) -> bool {
    let is = |o: &SheetObject| matches!(o, SheetObject::Table { .. }) && o.id() == id;
    env.data_tabs.contains(id)
        || objects.values().flatten().any(is)
        || ops
            .iter()
            .any(|op| matches!(op, CellOp::ObjectInsert { object, .. } if is(object)))
}

/// Apply `ops` in order to `grids` (tab key → grid of every sheet tab). On failure nothing tells
/// which ops already applied: the caller discards the grids.
pub fn apply_in(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    default_tab: &str,
    ops: &[CellOp],
    objects: &mut ObjectMap,
) -> Result<Applied, OpFailure> {
    let mut applied = Applied::default();
    let mut undo: Vec<Vec<CellOp>> = Vec::with_capacity(ops.len());
    let merges_before: BTreeMap<String, Vec<CellRange>> = grids
        .iter()
        .map(|(k, g)| (k.clone(), g.merges.clone()))
        .collect();
    let cond_before = cond_ops::lists(grids);
    for (index, op) in ops.iter().enumerate() {
        applied.begin_op(index);
        let key = op_tab(op, default_tab).to_string();
        if env.data_tabs.contains(&key) {
            return Err(invalid(
                index,
                "This is a data tab; edit its cells in the source",
            ));
        }
        if !grids.contains_key(&key) {
            return Err(invalid(
                index,
                format!("No sheet tab `{key}` in this workbook"),
            ));
        }
        // G6: `extract::write` applies these with the rows the route read.
        if op.reads_source() {
            return Err(invalid(index, "Extract must be the only change"));
        }
        // The route answers 501 before it comes here (co-editing T8 builds these).
        if op.is_sheet_op() {
            return Err(invalid(
                index,
                "Changing sheets with an op is not built yet",
            ));
        }
        if cond_ops::is_cond_op(op) {
            undo.push(cond_ops::apply(
                index,
                op,
                &key,
                grids,
                env,
                objects,
                &mut applied,
            )?);
            applied.end_op();
            continue;
        }
        if is_object_op(op) {
            let inv = object_op(index, op, &key, grids, env, objects, &mut applied)?;
            undo.push(inv);
            applied.end_op();
            continue;
        }
        // S5 B6: no cell changes; the store moves the threads (`collab::places`).
        if let CellOp::CommentAttach { items, .. } = op {
            crate::collab::places::check_attach(items).map_err(|r| invalid(index, r))?;
            applied.end_op();
            continue;
        }
        // G6: a link to a table that is gone is of no use; the cells of the undo still come back.
        // Nor is a link over cells somebody changed since: an update would replace them.
        if let CellOp::ExtractRelink {
            step: Some(step), ..
        } = op
        {
            let same = links::cells_hash(grid_mut(grids, &key), &step.link.range) == step.cells;
            if !same || !has_table(env, objects, ops, &step.link.object) {
                applied.end_op();
                continue;
            }
        }
        let rows_before = last_rows(grids, env.max_rows);
        let inv = match op {
            CellOp::SetAll { .. }
            | CellOp::Copy { .. }
            | CellOp::Move { .. }
            | CellOp::Fill { .. }
            | CellOp::InsertRows { .. }
            | CellOp::DeleteRows { .. }
            | CellOp::InsertCols { .. }
            | CellOp::DeleteCols { .. } => {
                shifting(index, op, &key, grids, env, &mut applied, objects)?
            }
            _ => {
                let charts = size_charts(index, op, &key, grids, objects, &mut applied)?;
                let grid = grid_mut(grids, &key);
                let mut inv = one_tab(index, op, &key, grid, env, &mut applied)?;
                inv.extend(charts);
                inv
            }
        };
        if let CellOp::Merge { range, mode, .. } = op {
            // The sheet's objects as they stand at this op, the ones this request placed too.
            let list = objects.get(&key).map_or(&[][..], Vec::as_slice);
            let taken: Vec<(String, CellRange)> = list
                .iter()
                .filter_map(|o| Some((o.name().to_string(), env.pivots.footprint(o)?)))
                .collect();
            merge_vs_objects(index, &merges::areas(range, *mode), &taken)?;
        }
        check_rows(index, grids, &rows_before, env.max_rows)?;
        check_cells_vs_objects(index, grids, objects, env.pivots, &applied.touched)?;
        applied.tabs.insert(key);
        undo.push(inv);
        applied.end_op();
    }
    applied.inverse = undo.into_iter().rev().flatten().collect();
    applied.touched.retain(|_, v| !v.is_empty());
    applied.merges = grids
        .iter()
        .filter(|(k, g)| merges_before.get(*k) != Some(&g.merges))
        .map(|(k, _)| k.clone())
        .collect();
    cond_ops::note_changes(&cond_before, grids, &mut applied);
    Ok(applied)
}

/// `409 object_overlap` when one of the `new` merged areas shares a cell with a table or pivot
/// footprint of `objects` (name, range).
fn merge_vs_objects(
    index: usize,
    new: &[CellRange],
    objects: &[(String, CellRange)],
) -> Result<(), OpFailure> {
    match objects
        .iter()
        .find(|(_, at)| new.iter().any(|a| merges::intersects(a, at)))
    {
        Some((name, at)) => Err(OpFailure::ObjectOverlap {
            index,
            object: Some(name.clone()),
            reason: format!(
                "Merged cells can't cut across {name} ({}). Move it or pick other cells.",
                merges::a1(at)
            ),
        }),
        None => Ok(()),
    }
}

/// Cells of `grid` inside `range` that hold input.
pub(crate) fn filled_in(grid: &Grid, range: &CellRange) -> bool {
    grid.cells
        .range((range.r0, 0)..=(range.r1, u32::MAX))
        .any(|(&(_, c), cell)| c >= range.c0 && c <= range.c1 && !cell.input.is_empty())
}

pub(crate) fn merged_message(range: &CellRange) -> String {
    format!(
        "That would cover merged cells in {}. Unmerge them or pick another place.",
        objects::a1_range(range)
    )
}

pub(crate) fn filled_message(range: &CellRange) -> String {
    format!(
        "That would cover filled cells in {}. Clear them or pick another place.",
        objects::a1_range(range)
    )
}

/// Refuse `object` when its footprint passes the sheet's edge (`MAX_ROWS` × `MAX_COLS`) or the
/// workspace's `max_rows`: C7, one rule for insert, move, resize and update. What fills its sheet
/// covers it by definition. Anchors near `u32::MAX` are refused, never wrapped.
pub fn check_bounds(index: usize, object: &SheetObject, max_rows: u32) -> Result<(), OpFailure> {
    check_bounds_from(index, object, None, max_rows)
}

/// [`check_bounds`] for an object that already stands as `before`: one already past a lowered
/// row limit may still be moved up or shrunk (its last row does not go further down); the
/// sheet's own edge is never relaxed.
fn check_bounds_from(
    index: usize,
    object: &SheetObject,
    before: Option<&SheetObject>,
    max_rows: u32,
) -> Result<(), OpFailure> {
    if objects::fills_sheet(object) {
        return Ok(());
    }
    let Some(fp) = objects::footprint(object, (MAX_ROWS, MAX_COLS)) else {
        return Ok(());
    };
    let anchor = object_anchor(object);
    if anchor.r >= MAX_ROWS || anchor.c >= MAX_COLS || fp.r1 >= MAX_ROWS || fp.c1 >= MAX_COLS {
        return Err(invalid(
            index,
            format!("That is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        ));
    }
    if fp.r1 >= max_rows {
        let stays = before
            .filter(|b| !objects::fills_sheet(b))
            .and_then(|b| objects::footprint(b, (MAX_ROWS, MAX_COLS)))
            .is_some_and(|old| old.r1 >= max_rows && fp.r1 <= old.r1);
        if !stays {
            return Err(invalid(
                index,
                format!(
                    "Row {} is past this workspace's limit of {max_rows} rows per sheet tab",
                    fp.r1 + 1
                ),
            ));
        }
    }
    Ok(())
}

fn object_host<'o>(
    index: usize,
    objects: &'o mut ObjectMap,
    tab: &str,
) -> Result<&'o mut Vec<SheetObject>, OpFailure> {
    objects
        .get_mut(tab)
        .ok_or_else(|| invalid(index, format!("No sheet tab `{tab}` in this workbook")))
}

/// Whether an op that puts `o` back on `tab`, where it is now, must allow it to have no room: it
/// has none now, or nobody knows.
fn may_be_blocked(env: &Env<'_>, o: &SheetObject) -> bool {
    matches!(o, SheetObject::Pivot { .. }) && !env.pivots.has_room(o)
}

/// Refuse `object` at its footprint when another object's footprint or a filled cell of `grid`
/// is there. `list` must not hold the object itself (or `skip_id` names it).
fn check_place(
    index: usize,
    object: &SheetObject,
    list: &[SheetObject],
    grid: &Grid,
    skip_id: Option<&str>,
    pivots: &Pivots,
    blocked: bool,
) -> Result<(), OpFailure> {
    let others = list.iter().filter(|o| Some(o.id()) != skip_id);
    charts::check_alone(index, object, others)?;
    // A pivot that had no room comes back as it was: only its anchor must be free, and another
    // pivot may cover even that.
    let blocked = blocked && matches!(object, SheetObject::Pivot { .. });
    let (fp, pivots) = match blocked {
        true => (Pivots::none().footprint(object), Pivots::none()),
        false => (pivots.footprint(object), pivots),
    };
    let Some(fp) = fp else {
        return Ok(());
    };
    if fp.r1 >= MAX_ROWS || fp.c1 >= MAX_COLS {
        return Err(invalid(
            index,
            format!("That is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        ));
    }
    if let Some((other, other_fp)) = pivots.first_overlap(list, &fp, skip_id) {
        return Err(OpFailure::ObjectOverlap {
            index,
            object: Some(other.name().to_string()),
            reason: objects::overlap_message(other, &other_fp),
        });
    }
    if filled_in(grid, &fp) {
        return Err(OpFailure::ObjectOverlap {
            index,
            object: None,
            reason: filled_message(&fp),
        });
    }
    if let Some(m) = grid.merges.iter().find(|m| merges::intersects(m, &fp)) {
        return Err(OpFailure::ObjectOverlap {
            index,
            object: None,
            reason: merged_message(m),
        });
    }
    Ok(())
}

/// After a cell op: no touched cell with input may sit inside a table or pivot footprint.
/// Clearing is allowed (it writes no input).
fn check_cells_vs_objects(
    index: usize,
    grids: &BTreeMap<String, &mut Grid>,
    objects: &ObjectMap,
    pivots: &Pivots,
    touched: &BTreeMap<String, BTreeSet<(u32, u32)>>,
) -> Result<(), OpFailure> {
    for (tab, cells) in touched {
        let (Some(list), Some(grid)) = (objects.get(tab), grids.get(tab)) else {
            continue;
        };
        for obj in list {
            let Some(fp) = pivots.footprint(obj) else {
                continue;
            };
            let hit = cells.iter().any(|&(r, c)| {
                r >= fp.r0
                    && r <= fp.r1
                    && c >= fp.c0
                    && c <= fp.c1
                    && grid.cells.get(&(r, c)).is_some_and(|x| !x.input.is_empty())
            });
            if hit {
                return Err(OpFailure::ObjectOverlap {
                    index,
                    object: Some(obj.name().to_string()),
                    reason: objects::overlap_message(obj, &fp),
                });
            }
        }
    }
    Ok(())
}

fn object_anchor(o: &SheetObject) -> Anchor {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor,
    }
}

fn set_anchor(o: &mut SheetObject, to: Anchor) {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor = to,
    }
}

fn same_kind(a: &SheetObject, b: &SheetObject) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

fn table_rules(o: &SheetObject) -> &[crate::sheet::cond::CondRule] {
    match o {
        SheetObject::Table { cond_formats, .. } => cond_formats.as_slice(),
        _ => &[],
    }
}

fn without_rules(o: &SheetObject) -> SheetObject {
    let mut copy = o.clone();
    if let SheetObject::Table { cond_formats, .. } = &mut copy {
        cond_formats.clear();
    }
    copy
}

/// Rule steps for a table's rule list that was changed by an `object_update`: the same ids in
/// order give updates; otherwise what left, what came, what moved.
fn push_rule_diff(
    out: &mut Vec<Step>,
    tab: &str,
    object: &str,
    old: &[crate::sheet::cond::CondRule],
    new: &[crate::sheet::cond::CondRule],
) {
    use crate::coedit::steps::RuleAction;
    let rule = |id: &str, action: RuleAction, at: usize| Step::Rule {
        tab: tab.to_string(),
        object: Some(object.to_string()),
        id: id.to_string(),
        action,
        at: at as u32,
        len: new.len() as u32,
        ranges: Vec::new(),
    };
    if old.len() == new.len() && old.iter().zip(new.iter()).all(|(a, b)| a.id == b.id) {
        for (at, (a, b)) in old.iter().zip(new.iter()).enumerate() {
            if a != b {
                out.push(rule(&a.id, RuleAction::Updated, at));
            }
        }
        return;
    }
    for (at, a) in old.iter().enumerate() {
        if !new.iter().any(|b| b.id == a.id) {
            out.push(rule(&a.id, RuleAction::Deleted, at));
        }
    }
    for (at, b) in new.iter().enumerate() {
        match old.iter().position(|a| a.id == b.id) {
            None => out.push(rule(&b.id, RuleAction::Inserted, at)),
            Some(old_at) => {
                if old_at != at {
                    out.push(rule(&b.id, RuleAction::Moved, at));
                } else if old[old_at] != *b {
                    out.push(rule(&b.id, RuleAction::Updated, at));
                }
            }
        }
    }
}

/// Apply one object op; returns its inverse. Records the changed sheets in `applied`.
fn object_op(
    index: usize,
    op: &CellOp,
    host: &str,
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    objects: &mut ObjectMap,
    applied: &mut Applied,
) -> Result<Vec<CellOp>, OpFailure> {
    let host = host.to_string();
    let mark = |applied: &mut Applied, tab: &str| {
        applied.object_tabs.insert(tab.to_string());
    };
    let inv = match op {
        CellOp::ObjectInsert {
            object, blocked, ..
        } => {
            let id = object.id().to_string();
            check_object_styles(object)
                .map_err(|(field, reason)| invalid(index, format!("{field}: {reason}")))?;
            if objects.values().flatten().any(|o| o.id() == id) || grids.contains_key(&id) {
                return Err(invalid(index, format!("The id `{id}` is already in use")));
            }
            let in_doc: usize = objects.values().map(Vec::len).sum();
            if in_doc >= objects::MAX_OBJECTS_PER_DOC {
                return Err(invalid(
                    index,
                    format!(
                        "A document holds at most {} objects",
                        objects::MAX_OBJECTS_PER_DOC
                    ),
                ));
            }
            let list = object_host(index, objects, &host)?;
            if list.len() >= objects::MAX_OBJECTS_PER_SHEET {
                return Err(invalid(
                    index,
                    format!(
                        "A sheet holds at most {} objects",
                        objects::MAX_OBJECTS_PER_SHEET
                    ),
                ));
            }
            check_bounds(index, object, env.max_rows)?;
            check_place(
                index,
                object,
                list,
                grid_mut(grids, &host),
                None,
                env.pivots,
                *blocked,
            )?;
            let list = object_host(index, objects, &host)?;
            list.push(object.clone());
            mark(applied, &host);
            applied.cur.tail.push(Step::Object {
                tab: host.clone(),
                id: id.clone(),
                kind: kind_of(object),
                action: ObjectAction::Inserted,
                from_tab: None,
                from: None,
                to: Some(object_anchor(object)),
                index: None,
                key: None,
                size: None,
            });
            vec![CellOp::ObjectDelete {
                tab: Some(host),
                id,
            }]
        }
        CellOp::ObjectDelete { id, .. } => {
            let list = object_host(index, objects, &host)?;
            let Some(pos) = list.iter().position(|o| o.id() == id) else {
                return Err(invalid(index, format!("No object `{id}` on this sheet")));
            };
            let object = list.remove(pos);
            // The objects above it (later in the list) are re-stacked after it, so undo
            // restores the z-order without a position on the wire.
            let above: Vec<SheetObject> = list[pos..].to_vec();
            mark(applied, &host);
            applied.cur.tail.push(Step::Object {
                tab: host.clone(),
                id: id.clone(),
                kind: kind_of(&object),
                action: ObjectAction::Deleted,
                from_tab: None,
                from: Some(object_anchor(&object)),
                to: None,
                index: None,
                key: None,
                size: None,
            });
            let mut inverse = vec![CellOp::ObjectInsert {
                tab: Some(host.clone()),
                blocked: may_be_blocked(env, &object),
                object,
                auto_cols: false,
            }];
            inverse.extend(above.iter().map(|o| CellOp::ObjectDelete {
                tab: Some(host.clone()),
                id: o.id().to_string(),
            }));
            inverse.extend(above.into_iter().map(|object| CellOp::ObjectInsert {
                tab: Some(host.clone()),
                blocked: may_be_blocked(env, &object),
                object,
                auto_cols: false,
            }));
            inverse
        }
        CellOp::ObjectMove {
            id,
            anchor,
            to_tab,
            blocked,
            index: place,
            home,
            ..
        } => {
            let target = to_tab.clone().unwrap_or_else(|| host.clone());
            if !grids.contains_key(&target) || env.data_tabs.contains(&target) {
                return Err(invalid(
                    index,
                    format!("No sheet tab `{target}` in this workbook"),
                ));
            }
            let list = object_host(index, objects, &host)?;
            let Some(pos) = list.iter().position(|o| o.id() == id) else {
                return Err(invalid(index, format!("No object `{id}` on this sheet")));
            };
            let mut moved = list[pos].clone();
            let before = moved.clone();
            let old = object_anchor(&moved);
            set_anchor(&mut moved, *anchor);
            let old_home = match home {
                Some(home) => Some(
                    charts::set_home(&mut moved, home).map_err(|reason| invalid(index, reason))?,
                ),
                None => None,
            };
            check_bounds_from(index, &moved, Some(&before), env.max_rows)?;
            if target != host
                && object_host(index, objects, &target)?.len() >= objects::MAX_OBJECTS_PER_SHEET
            {
                return Err(invalid(
                    index,
                    format!(
                        "A sheet holds at most {} objects",
                        objects::MAX_OBJECTS_PER_SHEET
                    ),
                ));
            }
            let others: Vec<SheetObject> = {
                let tl = object_host(index, objects, &target)?;
                tl.iter()
                    .filter(|o| o.id() != id.as_str())
                    .cloned()
                    .collect()
            };
            check_place(
                index,
                &moved,
                &others,
                grid_mut(grids, &target),
                None,
                env.pivots,
                *blocked,
            )?;
            let list = object_host(index, objects, &host)?;
            // The undo names the old place when the object left it.
            let mut left = None;
            if target == host {
                list[pos] = moved;
                if let Some(place) = place {
                    charts::restack(list, id, *place);
                    left = (list[pos].id() != id).then_some(pos as u32);
                }
            } else {
                list.remove(pos);
                left = Some(pos as u32);
                let list = object_host(index, objects, &target)?;
                list.insert(charts::place(list, *place), moved);
                mark(applied, &target);
            }
            mark(applied, &host);
            if target != host || old != *anchor {
                applied.cur.tail.push(Step::Object {
                    tab: target.clone(),
                    id: id.clone(),
                    kind: kind_of(&before),
                    action: ObjectAction::Moved,
                    from_tab: (target != host).then(|| host.clone()),
                    from: Some(old),
                    to: Some(*anchor),
                    index: None,
                    key: None,
                    size: None,
                });
            }
            vec![CellOp::ObjectMove {
                tab: Some(target.clone()),
                id: id.clone(),
                anchor: old,
                to_tab: (target != host).then_some(host),
                blocked: may_be_blocked(env, &before),
                index: left,
                home: old_home,
            }]
        }
        CellOp::ObjectResize { id, size, px, .. } => {
            let list = object_host(index, objects, &host)?;
            let Some(pos) = list.iter().position(|o| o.id() == id) else {
                return Err(invalid(index, format!("No object `{id}` on this sheet")));
            };
            let mut next = list[pos].clone();
            let resized: bool;
            let inverse = match &mut next {
                SheetObject::Table { size: s, .. } => {
                    let Some(new) = size else {
                        return Err(invalid(index, "A table resizes with `size`"));
                    };
                    let old = std::mem::replace(s, *new);
                    resized = old != *new;
                    CellOp::ObjectResize {
                        tab: Some(host.clone()),
                        id: id.clone(),
                        size: Some(old),
                        px: None,
                    }
                }
                SheetObject::Chart { px: p, .. } => {
                    let Some(new) = px else {
                        return Err(invalid(index, "A chart resizes with `px`"));
                    };
                    let old = std::mem::replace(p, *new);
                    resized = old != *new;
                    CellOp::ObjectResize {
                        tab: Some(host.clone()),
                        id: id.clone(),
                        size: None,
                        px: Some(old),
                    }
                }
                SheetObject::Pivot { .. } => {
                    return Err(invalid(
                        index,
                        "A pivot resizes with its output, not by hand",
                    ))
                }
            };
            let list = object_host(index, objects, &host)?.clone();
            check_bounds_from(index, &next, Some(&list[pos]), env.max_rows)?;
            check_place(
                index,
                &next,
                &list,
                grid_mut(grids, &host),
                Some(id),
                env.pivots,
                false,
            )?;
            let anchor = object_anchor(&next);
            let kind = kind_of(&next);
            let table_size = match &next {
                SheetObject::Table { size, .. } => Some(*size),
                _ => None,
            };
            object_host(index, objects, &host)?[pos] = next;
            mark(applied, &host);
            if resized {
                applied.cur.tail.push(Step::Object {
                    tab: host.clone(),
                    id: id.clone(),
                    kind,
                    action: ObjectAction::Resized,
                    from_tab: None,
                    from: None,
                    to: Some(anchor),
                    index: None,
                    key: None,
                    size: table_size,
                });
            }
            vec![inverse]
        }
        CellOp::ObjectUpdate { object, .. } => {
            let id = object.id().to_string();
            check_object_styles(object)
                .map_err(|(field, reason)| invalid(index, format!("{field}: {reason}")))?;
            let list = object_host(index, objects, &host)?;
            let Some(pos) = list.iter().position(|o| o.id() == id) else {
                return Err(invalid(index, format!("No object `{id}` on this sheet")));
            };
            let previous = list[pos].clone();
            if !same_kind(&previous, object) {
                return Err(invalid(index, "An object's type cannot change"));
            }
            if object_anchor(&previous) != object_anchor(object) {
                return Err(invalid(index, "Use object_move to change an anchor"));
            }
            let object = &charts::keep_place(object, &previous);
            let snapshot = list.clone();
            check_bounds_from(index, object, Some(&previous), env.max_rows)?;
            check_place(
                index,
                object,
                &snapshot,
                grid_mut(grids, &host),
                Some(&id),
                env.pivots,
                may_be_blocked(env, &previous),
            )?;
            // A client is not told a table's rules with the document, so one without rules leaves
            // them as they are, and so does its inverse (G7b).
            let mut object = object.clone();
            let mut previous = previous;
            if let (
                SheetObject::Table {
                    cond_formats: new, ..
                },
                SheetObject::Table {
                    cond_formats: old, ..
                },
            ) = (&mut object, &mut previous)
            {
                if new.is_empty() || new == old {
                    *new = std::mem::take(old);
                }
            }
            let old_rules = table_rules(&previous).to_vec();
            let new_rules = table_rules(&object).to_vec();
            let rules_changed = old_rules != new_rules;
            let def_changed = without_rules(&previous) != without_rules(&object);
            if def_changed {
                applied.cur.tail.push(Step::Object {
                    tab: host.clone(),
                    id: id.clone(),
                    kind: kind_of(&object),
                    action: ObjectAction::Updated,
                    from_tab: None,
                    from: None,
                    to: Some(object_anchor(&object)),
                    index: None,
                    key: None,
                    size: None,
                });
                if let (
                    SheetObject::Table {
                        name: old_name,
                        columns: old_cols,
                        ..
                    },
                    SheetObject::Table {
                        name: new_name,
                        columns: new_cols,
                        ..
                    },
                ) = (&previous, &object)
                {
                    if old_name != new_name {
                        applied.cur.tail.push(Step::Renamed {
                            kind: crate::coedit::steps::RenameKind::Table,
                            from: old_name.clone(),
                            to: new_name.clone(),
                            tab: Some(host.clone()),
                            object: Some(id.clone()),
                        });
                    }
                    for (a, b) in old_cols.iter().zip(new_cols.iter()) {
                        if a.id != b.id {
                            applied.cur.tail.push(Step::Renamed {
                                kind: crate::coedit::steps::RenameKind::Column,
                                from: a.id.clone(),
                                to: b.id.clone(),
                                tab: Some(host.clone()),
                                object: Some(id.clone()),
                            });
                        }
                    }
                }
            }
            if rules_changed {
                push_rule_diff(&mut applied.cur.tail, &host, &id, &old_rules, &new_rules);
            }
            object_host(index, objects, &host)?[pos] = object;
            mark(applied, &host);
            vec![CellOp::ObjectUpdate {
                tab: Some(host),
                object: previous,
            }]
        }
        CellOp::PivotToggle { id, at, key, .. } => {
            let list = object_host(index, objects, &host)?;
            let found = list.iter_mut().find(|o| o.id() == id);
            let Some(object) = found.filter(|o| matches!(o, SheetObject::Pivot { .. })) else {
                return Err(invalid(index, format!("No pivot `{id}` on this sheet")));
            };
            let key = match (at, key) {
                (Some(at), _) => env.pivots.group(object, *at).map(str::to_string),
                (None, key) => key.clone().filter(|k| pivot_ops::is_key(k)),
            };
            let Some(key) = key else {
                return Err(invalid(
                    index,
                    match at {
                        Some(_) => "There is no group to expand or collapse at that cell",
                        None => "`key` is the 16 hex digits an inverse gave",
                    },
                ));
            };
            let by_label = env.pivots.by_label(object);
            let at_anchor = object_anchor(object);
            if let SheetObject::Pivot { viz, .. } = object {
                pivot_ops::toggle(viz, &key, &by_label).map_err(|reason| invalid(index, reason))?;
            }
            mark(applied, &host);
            applied.cur.tail.push(Step::Object {
                tab: host.clone(),
                id: id.clone(),
                kind: ObjectKind::Pivot,
                action: ObjectAction::Toggled,
                from_tab: None,
                from: None,
                to: Some(at_anchor),
                index: None,
                key: Some(key.clone()),
                size: None,
            });
            vec![CellOp::PivotToggle {
                tab: Some(host),
                id: id.clone(),
                at: None,
                key: Some(key),
            }]
        }
        CellOp::ObjectOrder { id, index: to, .. } => {
            let list = object_host(index, objects, &host)?;
            let Some(from) = charts::restack(list, id, *to) else {
                return Err(invalid(index, format!("No object `{id}` on this sheet")));
            };
            if list[from].id() == id {
                return Ok(Vec::new());
            }
            let (kind, anchor) = match list.iter().find(|o| o.id() == id) {
                Some(o) => (kind_of(o), object_anchor(o)),
                None => unreachable!("restack found the object"),
            };
            mark(applied, &host);
            applied.cur.tail.push(Step::Object {
                tab: host.clone(),
                id: id.clone(),
                kind,
                action: ObjectAction::Ordered,
                from_tab: None,
                from: None,
                to: Some(anchor),
                index: Some(*to),
                key: None,
                size: None,
            });
            vec![CellOp::ObjectOrder {
                tab: Some(host),
                id: id.clone(),
                index: from as u32,
            }]
        }
        _ => unreachable!("only object ops reach here"),
    };
    applied.objects_changed += 1;
    Ok(inv)
}

/// Per tab key: the last used row (cell or row height) and how many cells and row heights
/// sit at or past `max_rows`.
fn last_rows(
    grids: &BTreeMap<String, &mut Grid>,
    max_rows: u32,
) -> BTreeMap<String, (Option<u32>, usize)> {
    grids
        .iter()
        .map(|(k, g)| (k.clone(), (last_row(g), over_rows(g, max_rows))))
        .collect()
}

fn last_row(g: &Grid) -> Option<u32> {
    g.last_row()
}

/// Cells and row heights at or past `max_rows`.
fn over_rows(g: &Grid, max_rows: u32) -> usize {
    g.cells.range((max_rows, 0)..).count() + g.row_heights.range(max_rows..).count()
}

/// Refuse op `index` if it wrote anything new at or past `max_rows`: the tab's last used row
/// moved there, or it now holds more cells (or row heights) past the limit than before (a new
/// cell below the old last row of a tab already past a lowered limit). Editing, moving,
/// clearing or deleting what is already there passes, so an oversized tab can be shrunk.
fn check_rows(
    index: usize,
    grids: &BTreeMap<String, &mut Grid>,
    before: &BTreeMap<String, (Option<u32>, usize)>,
    max_rows: u32,
) -> Result<(), OpFailure> {
    for (key, g) in grids {
        let Some(last) = last_row(g) else { continue };
        let (last_before, over_before) = before.get(key).copied().unwrap_or((None, 0));
        let grew = last_before.is_none_or(|b| last > b);
        let added = over_rows(g, max_rows) > over_before;
        if last >= max_rows && (grew || added) {
            let reason = if grew {
                format!(
                    "Row {} is past this workspace's limit of {max_rows} rows per sheet tab",
                    last + 1
                )
            } else {
                format!(
                    "This tab is already past this workspace's limit of {max_rows} rows per \
                     sheet tab: existing cells there can be edited or cleared, but no new ones \
                     added"
                )
            };
            return Err(invalid(index, reason));
        }
    }
    Ok(())
}

/// The index of the first op that pastes data-tab values (`set_range` with `from_data_tab`).
/// The route refuses it with `403 paste_blocked` before any op applies when the workspace has
/// `sheets.paste_from_data = block` (decision O2), so a blocked request writes nothing.
pub fn first_data_paste(ops: &[CellOp]) -> Option<usize> {
    ops.iter().position(|op| {
        matches!(
            op,
            CellOp::SetRange {
                from_data_tab: Some(_),
                ..
            }
        )
    })
}

/// Whether `ops` move rows or columns, or place, move, resize or remove an object, which moves
/// the workbook's `layout_rev` (S5 spec §5.3, plan B2). Values, formats, sizes, freezes and a
/// plain `object_update` leave it alone; an update that renames a table or relabels its column
/// moves it through the document compare in the store.
pub fn moves_layout(ops: &[CellOp]) -> bool {
    ops.iter().any(|op| {
        matches!(
            op,
            CellOp::InsertRows { .. }
                | CellOp::DeleteRows { .. }
                | CellOp::InsertCols { .. }
                | CellOp::DeleteCols { .. }
                | CellOp::ObjectInsert { .. }
                | CellOp::ObjectMove { .. }
                | CellOp::ObjectResize { .. }
                | CellOp::ObjectDelete { .. }
                | CellOp::Explode { .. }
        )
    })
}

/// Every data-tab paste in `ops` as (target tab key, source data tab key, cell count), for the
/// `sheet.paste` audit events (S2 spec §7.3). Counts cells, never values.
pub fn data_pastes<'a>(ops: &'a [CellOp], default_tab: &'a str) -> Vec<(&'a str, &'a str, u64)> {
    ops.iter()
        .filter_map(|op| match op {
            CellOp::SetRange {
                inputs,
                from_data_tab: Some(from),
                ..
            } => Some((
                op_tab(op, default_tab),
                from.as_str(),
                inputs.iter().map(|row| row.len() as u64).sum(),
            )),
            _ => None,
        })
        .collect()
}

pub(super) fn grid_mut<'g>(grids: &'g mut BTreeMap<String, &mut Grid>, key: &str) -> &'g mut Grid {
    grids
        .get_mut(key)
        .map(|g| &mut **g)
        .expect("the tab was checked")
}

pub(super) fn name_of<'a>(env: &Env<'a>, key: &'a str) -> &'a str {
    env.names.get(key).map_or(key, String::as_str)
}

/// The ops that change one tab only.
#[allow(clippy::too_many_arguments)]
fn one_tab(
    index: usize,
    op: &CellOp,
    key: &str,
    grid: &mut Grid,
    env: &Env<'_>,
    applied: &mut Applied,
) -> Result<Vec<CellOp>, OpFailure> {
    let key = key.to_string();
    Ok(match op {
        CellOp::Set { r, c, input, .. } => {
            check_cell(index, *r, *c)?;
            refuse_hidden(index, &grid.merges, &one(*r, *c), |_, _| !input.is_empty())?;
            let old = grid
                .cells
                .get(&(*r, *c))
                .map(|x| x.input.clone())
                .unwrap_or_default();
            set_input(grid, *r, *c, input);
            touch(applied, &key, (*r, *c));
            applied.cur.what = crate::coedit::steps::CellWhat::Text;
            applied.cur.cleared = input.is_empty();
            if old == *input {
                applied.cur.cells.remove(&key);
            }
            vec![CellOp::Set {
                tab: Some(key.clone()),
                r: *r,
                c: *c,
                input: old,
            }]
        }
        CellOp::SetRange {
            r,
            c,
            inputs,
            from_data_tab,
            ..
        } => {
            // A data-tab paste under `sheets.paste_from_data = block` never gets here: the route
            // refuses it with 403 `paste_blocked` (see [`first_data_paste`]) and audits an
            // allowed one as `sheet.paste` (see [`data_pastes`]).
            if let Some(from) = from_data_tab {
                if !env.data_tabs.contains(from) {
                    return Err(invalid(
                        index,
                        format!("from_data_tab `{from}` is not a data tab in this workbook"),
                    ));
                }
            }
            if inputs.is_empty() || inputs.iter().any(Vec::is_empty) {
                return Err(invalid(
                    index,
                    "inputs must have at least one row and column",
                ));
            }
            let width = inputs.iter().map(Vec::len).max().unwrap_or(1) as u32;
            let range = CellRange {
                r0: *r,
                c0: *c,
                r1: r.saturating_add(inputs.len() as u32 - 1),
                c1: c.saturating_add(width - 1),
            };
            check_range(index, &range)?;
            refuse_hidden(index, &grid.merges, &range, |rr, cc| {
                inputs
                    .get((rr - r) as usize)
                    .and_then(|row| row.get((cc - c) as usize))
                    .is_some_and(|v| !v.is_empty())
            })?;
            let restore = input_restore(&key, grid, &range);
            let mut changed = BTreeSet::new();
            for (dr, row) in inputs.iter().enumerate() {
                for (dc, input) in row.iter().enumerate() {
                    let (rr, cc) = (r + dr as u32, c + dc as u32);
                    let old = grid.cells.get(&(rr, cc)).map_or("", |x| x.input.as_str());
                    if old != input {
                        changed.insert((rr, cc));
                    }
                    set_input(grid, rr, cc, input);
                    touch(applied, &key, (rr, cc));
                }
            }
            applied.cur.what = crate::coedit::steps::CellWhat::Text;
            applied.cur.cleared = inputs.iter().all(|row| row.iter().all(|v| v.is_empty()));
            if changed.is_empty() {
                applied.cur.cells.remove(&key);
            } else {
                applied.cur.cells.insert(key.clone(), changed);
            }
            vec![restore]
        }
        CellOp::Clear { range, what, .. } => {
            check_range(index, range)?;
            applied.cur.what = match what {
                ClearWhat::Contents => crate::coedit::steps::CellWhat::Text,
                ClearWhat::Formats => crate::coedit::steps::CellWhat::Style,
                ClearWhat::All => crate::coedit::steps::CellWhat::Both,
            };
            applied.cur.cleared = matches!(what, ClearWhat::Contents | ClearWhat::All);
            let mut inv = Vec::new();
            if matches!(what, ClearWhat::Contents | ClearWhat::All) {
                let gone: Vec<crate::dto::ExtractLink> = grid
                    .extracts
                    .iter()
                    .filter(|l| merges::contains(range, &l.range))
                    .cloned()
                    .collect();
                for l in &gone {
                    applied
                        .cur
                        .tail
                        .push(link_step(&key, l, LinkAction::Removed));
                }
                inv.push(input_restore(&key, grid, range));
                inv.extend(links::cleared(grid, &key, range));
            }
            if matches!(what, ClearWhat::Formats | ClearWhat::All) {
                inv.extend(style_restore(&key, grid, range));
            }
            for k in cells_in(grid, range) {
                if let Some(cell) = grid.cells.get_mut(&k) {
                    if matches!(what, ClearWhat::Contents | ClearWhat::All) {
                        cell.input.clear();
                    }
                    if matches!(what, ClearWhat::Formats | ClearWhat::All) {
                        cell.style = StyleAttrs::default();
                    }
                    if cell.input.is_empty() && cell.style.is_default() {
                        grid.cells.remove(&k);
                    }
                }
                touch(applied, &key, k);
            }
            inv
        }
        CellOp::Format { range, style, .. } => {
            validate_patch(index, style)?;
            check_range(index, range)?;
            applied.cur.what = crate::coedit::steps::CellWhat::Style;
            let inv = style_restore(&key, grid, range);
            patch_range(grid, &key, range, style, applied);
            inv
        }
        CellOp::Borders {
            range,
            preset,
            side,
            ..
        } => {
            check_range(index, range)?;
            if let Some(side) = side {
                validate_side(index, "side", side)?;
            }
            applied.cur.what = crate::coedit::steps::CellWhat::Style;
            let patches = borders::expand_borders(range, *preset, side.as_ref());
            // `none` also edits the cells just outside the range: restore them too.
            let inv = borders::bounds(&patches)
                .map(|b| style_restore(&key, grid, &b))
                .unwrap_or_default();
            for (r, p) in &patches {
                let patch = StylePatch {
                    borders: Some(Some(p.clone())),
                    ..StylePatch::default()
                };
                patch_range(grid, &key, r, &patch, applied);
            }
            inv
        }
        CellOp::ExtractUnlink { id, .. } => {
            let link = links::find(grid, id)
                .map_err(|r| invalid(index, r))?
                .clone();
            let inv = links::unlink(grid, &key, id).map_err(|r| invalid(index, r))?;
            applied
                .cur
                .tail
                .push(link_step(&key, &link, LinkAction::Removed));
            vec![inv]
        }
        CellOp::ExtractRelink { step, .. } => {
            let step = step.as_ref();
            let step = step.ok_or_else(|| invalid(index, "A link comes from an undo step only"))?;
            let existed = grid.extracts.iter().any(|l| l.id == step.link.id);
            let inv = links::attach(grid, &key, &step.link).map_err(|r| invalid(index, r))?;
            let action = if existed {
                LinkAction::Updated
            } else {
                LinkAction::Added
            };
            applied.cur.tail.push(link_step(&key, &step.link, action));
            vec![inv]
        }
        CellOp::Resize { cols, rows, .. } => {
            let empty = BTreeMap::new();
            let cols = parse_sizes(index, "cols", cols.as_ref().unwrap_or(&empty), MAX_COLS)?;
            let rows = parse_sizes(index, "rows", rows.as_ref().unwrap_or(&empty), MAX_ROWS)?;
            let mut old_cols = BTreeMap::new();
            let mut changed_cols = Vec::new();
            for (i, w) in cols {
                let old = grid
                    .col_widths
                    .get(&i)
                    .copied()
                    .unwrap_or(DEFAULT_COL_WIDTH);
                if old != w {
                    changed_cols.push(i);
                }
                old_cols.insert(i.to_string(), old);
                grid.col_widths.insert(i, w);
            }
            let mut old_rows = BTreeMap::new();
            let mut changed_rows = Vec::new();
            for (i, h) in rows {
                let old = grid
                    .row_heights
                    .get(&i)
                    .copied()
                    .unwrap_or(DEFAULT_ROW_HEIGHT);
                if old != h {
                    changed_rows.push(i);
                }
                old_rows.insert(i.to_string(), old);
                grid.row_heights.insert(i, h);
            }
            grid.normalise();
            changed_cols.sort_unstable();
            changed_rows.sort_unstable();
            if !changed_cols.is_empty() || !changed_rows.is_empty() {
                applied.cur.head.push(Step::Layout {
                    tab: key.clone(),
                    rows: changed_rows,
                    cols: changed_cols,
                    frozen: None,
                });
            }
            vec![CellOp::Resize {
                tab: Some(key.clone()),
                cols: (!old_cols.is_empty()).then_some(old_cols),
                rows: (!old_rows.is_empty()).then_some(old_rows),
            }]
        }
        CellOp::Freeze { rows, columns, .. } => {
            if *rows >= MAX_ROWS || *columns >= MAX_COLS {
                return Err(invalid(index, "Frozen panes must stay inside the sheet"));
            }
            let old = grid.frozen;
            grid.frozen.rows = *rows;
            grid.frozen.columns = *columns;
            if old.rows != *rows || old.columns != *columns {
                applied.cur.head.push(Step::Layout {
                    tab: key.clone(),
                    rows: Vec::new(),
                    cols: Vec::new(),
                    frozen: Some(crate::coedit::steps::FrozenStep {
                        rows: *rows,
                        columns: *columns,
                    }),
                });
            }
            vec![CellOp::Freeze {
                tab: Some(key.clone()),
                rows: old.rows,
                columns: old.columns,
            }]
        }
        CellOp::Merge { range, mode, .. } => {
            check_range(index, range)?;
            applied.cur.what = crate::coedit::steps::CellWhat::Text;
            applied.cur.cleared = true;
            let new = merges::areas(range, *mode);
            if new.is_empty() {
                return Err(invalid(index, "Select at least two cells to merge."));
            }
            if let Some(m) = merges::partial_overlap(&grid.merges, range) {
                return Err(OpFailure::Merged {
                    index,
                    reason: format!(
                        "You can't merge across part of a merged area ({}).",
                        merges::a1(m)
                    ),
                });
            }
            let objects = env.footprints.get(&key).map_or(&[][..], Vec::as_slice);
            merge_vs_objects(index, &new, objects)?;
            let (replaced, kept): (Vec<CellRange>, Vec<CellRange>) = grid
                .merges
                .iter()
                .copied()
                .partition(|m| merges::contains(range, m));
            if kept.len() + new.len() > merges::MAX_MERGES {
                return Err(invalid(
                    index,
                    "A sheet tab can hold at most 10,000 merged areas.",
                ));
            }
            // Undo: drop the new areas, put back the inputs they cleared, then the merges
            // they replaced (whose hidden cells were already empty).
            let mut inv = vec![CellOp::Unmerge {
                tab: Some(key.clone()),
                range: *range,
            }];
            for a in &new {
                let hidden: Vec<(u32, u32)> = cells_in(grid, a)
                    .into_iter()
                    .filter(|&(r, c)| (r, c) != (a.r0, a.c0))
                    .filter(|k| grid.cells.get(k).is_some_and(|x| !x.input.is_empty()))
                    .collect();
                for (r, c) in hidden {
                    let old = grid.cells[&(r, c)].input.clone();
                    inv.push(CellOp::Set {
                        tab: Some(key.clone()),
                        r,
                        c,
                        input: old,
                    });
                    set_input(grid, r, c, "");
                    touch(applied, &key, (r, c));
                }
            }
            inv.extend(replaced.iter().map(|m| CellOp::Merge {
                tab: Some(key.clone()),
                range: *m,
                mode: MergeMode::All,
            }));
            let sorted = |list: &[CellRange]| {
                let mut v = list.to_vec();
                v.sort_by_key(|m| (m.r0, m.c0, m.r1, m.c1));
                v
            };
            if sorted(&new) != sorted(&replaced) {
                applied.cur.head.push(Step::Merged {
                    tab: key.clone(),
                    added: new.clone(),
                    removed: replaced.clone(),
                });
            }
            grid.merges = kept;
            grid.merges.extend(new);
            merges::normalise(&mut grid.merges);
            inv
        }
        CellOp::Unmerge { range, .. } => {
            check_range(index, range)?;
            let (removed, kept): (Vec<CellRange>, Vec<CellRange>) = grid
                .merges
                .iter()
                .copied()
                .partition(|m| merges::intersects(range, m));
            if !removed.is_empty() {
                applied.cur.head.push(Step::Unmerged {
                    tab: key.clone(),
                    ranges: removed.clone(),
                });
            }
            grid.merges = kept;
            removed
                .into_iter()
                .map(|m| CellOp::Merge {
                    tab: Some(key.clone()),
                    range: m,
                    mode: MergeMode::All,
                })
                .collect()
        }
        // G2 T1: the contract only. The route answers 409 `doc_schema` before ops apply; T5
        // implements these.
        CellOp::ObjectInsert { .. }
        | CellOp::ObjectMove { .. }
        | CellOp::ObjectOrder { .. }
        | CellOp::ObjectResize { .. }
        | CellOp::ObjectUpdate { .. }
        | CellOp::ObjectDelete { .. }
        | CellOp::PivotToggle { .. } => {
            return Err(invalid(index, "Objects are not enabled on this server yet"))
        }
        _ => unreachable!("reference-shifting ops are applied by `shifting`"),
    })
}

fn link_step(key: &str, l: &crate::dto::ExtractLink, action: LinkAction) -> Step {
    Step::Link {
        tab: key.to_string(),
        id: l.id.clone(),
        object: l.object.clone(),
        range: l.range,
        header: l.header,
        action,
    }
}

/// Positions of the stored cells inside `range`.
fn cells_in(grid: &Grid, range: &CellRange) -> Vec<(u32, u32)> {
    grid.cells
        .range((range.r0, 0)..=(range.r1, u32::MAX))
        .filter(|((_, c), _)| *c >= range.c0 && *c <= range.c1)
        .map(|(k, _)| *k)
        .collect()
}

fn in_rect((r, c): (u32, u32), range: &CellRange) -> bool {
    r >= range.r0 && r <= range.r1 && c >= range.c0 && c <= range.c1
}

/// Replace a cell's input and style.
fn put_cell(grid: &mut Grid, pos: (u32, u32), input: String, style: StyleAttrs) {
    if input.is_empty() && style.is_default() {
        grid.cells.remove(&pos);
    } else {
        grid.cells.insert(pos, GridCell { input, style });
    }
}

fn touch(applied: &mut Applied, key: &str, pos: (u32, u32)) {
    applied
        .touched
        .entry(key.to_string())
        .or_default()
        .insert(pos);
    applied.cur.cell(key, pos);
}

/// A cell whose formula text a line or move op rewrote (a `Cells` step of its own, never the
/// cells that only moved).
fn touch_rewrote(applied: &mut Applied, key: &str, pos: (u32, u32)) {
    applied
        .touched
        .entry(key.to_string())
        .or_default()
        .insert(pos);
    applied.cur.rewrote(key, pos);
}

/// `input` copied `dr` rows and `dc` columns away (only formulas change).
fn offset(input: &str, dr: i64, dc: i64) -> String {
    shift::rewrite(input, "", &Edit::Offset { dr, dc }).unwrap_or_else(|| input.to_string())
}

/// Rewrite every formula of every sheet tab with `edit`, except where `skip` says so; returns
/// `set` ops that put the old text back (positions as they are now).
fn rewrite_all(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    edit: &Edit<'_>,
    applied: &mut Applied,
    skip: impl Fn(&str, (u32, u32)) -> bool,
) -> Vec<CellOp> {
    let mut restores = Vec::new();
    for (key, grid) in grids.iter_mut() {
        let here = env.names.get(key).map_or(key.as_str(), String::as_str);
        for (pos, cell) in grid.cells.iter_mut() {
            if !cell.input.starts_with('=') || skip(key, *pos) {
                continue;
            }
            if let Some(new) = shift::rewrite(&cell.input, here, edit) {
                let old = std::mem::replace(&mut cell.input, new);
                restores.push(CellOp::Set {
                    tab: Some(key.clone()),
                    r: pos.0,
                    c: pos.1,
                    input: old,
                });
                touch_rewrote(applied, key, *pos);
                applied.tabs.insert(key.clone());
            }
        }
    }
    restores
}

/// Size the floating charts of `key` for a `resize` of lines under them (G5); returns the ops
/// that put them back after its inverse. Any other op changes none.
fn size_charts(
    index: usize,
    op: &CellOp,
    key: &str,
    grids: &mut BTreeMap<String, &mut Grid>,
    objects: &mut ObjectMap,
    applied: &mut Applied,
) -> Result<Vec<CellOp>, OpFailure> {
    let (CellOp::Resize { cols, rows, .. }, Some(list)) = (op, objects.get_mut(key)) else {
        return Ok(Vec::new());
    };
    let grid = grid_mut(grids, key);
    let mut undo = Vec::new();
    for (axis, what, sizes, max) in [
        (Axis::Cols, "cols", cols, MAX_COLS),
        (Axis::Rows, "rows", rows, MAX_ROWS),
    ] {
        let Some(sizes) = sizes else { continue };
        let sizes = parse_sizes(index, what, sizes, max)?.into_iter().collect();
        let edit = LineEdit::Resize(&sizes);
        // The last change is undone first: each op holds the whole size of before it.
        let mut back = charts::resize_with_lines(key, list, grid, axis, &edit);
        back.append(&mut undo);
        undo = back;
    }
    count_charts(key, &undo, &BTreeSet::new(), applied);
    Ok(undo)
}

/// Note the charts `undo` puts back as changed, besides the objects `counted` already.
fn count_charts(key: &str, undo: &[CellOp], counted: &BTreeSet<String>, applied: &mut Applied) {
    let ids: BTreeSet<&str> = undo
        .iter()
        .filter_map(|op| match op {
            CellOp::ObjectResize { id, .. } if !counted.contains(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if !ids.is_empty() {
        applied.object_tabs.insert(key.to_string());
        applied.objects_changed += ids.len();
    }
}

/// Note the charts `moved` (their sheet and id) as changed, each once with those `counted` already.
fn count_moved(
    moved: Vec<(String, String)>,
    counted: &mut BTreeSet<String>,
    applied: &mut Applied,
) {
    for (tab, id) in moved {
        applied.object_tabs.insert(tab);
        applied.objects_changed += usize::from(counted.insert(id));
    }
}

/// Move the anchors of `key`'s objects and size its charts for an insert or delete of lines, and
/// return the ops that put each back (a chart needs them; the rest they only confirm). The charts
/// that came from this sheet keep their way back to it, and those that read its cells follow them.
#[allow(clippy::too_many_arguments)]
fn shift_objects(
    index: usize,
    objects: &mut ObjectMap,
    key: &str,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
    applied: &mut Applied,
    pivots: &Pivots,
    grid: &Grid,
) -> Result<Vec<CellOp>, OpFailure> {
    if !objects.contains_key(key) {
        return Ok(Vec::new());
    }
    let edit = match insert {
        true => LineEdit::Insert { at, count },
        false => LineEdit::Delete { at, count },
    };
    let lines = |insert: bool| match insert {
        true => Edit::Insert {
            tab: key,
            axis,
            at,
            count,
        },
        false => Edit::Delete {
            tab: key,
            axis,
            at,
            count,
        },
    };
    let ranges = charts::follow_ranges(objects, &lines(insert), Some(&lines(!insert)));
    let ranges = ranges.map_err(|r| invalid(index, r))?;
    let list = object_host(index, objects, key)?;
    let sized = charts::resize_with_lines(key, list, grid, axis, &edit);
    let taken = |o: &SheetObject| pivots.footprint(o);
    let shifted = objects::shift_anchors_in(list, axis, at, count, insert, &taken);
    let changes = shifted.map_err(|c| OpFailure::ObjectOverlap {
        index,
        object: Some(c.object),
        reason: c.message,
    })?;
    if !changes.is_empty() {
        applied.object_tabs.insert(key.to_string());
        applied.objects_changed += changes.len();
    }
    let mut counted: BTreeSet<String> = changes.iter().map(|ch| ch.id.clone()).collect();
    count_charts(key, &sized, &counted, applied);
    counted.extend(sized.iter().filter_map(|op| match op {
        CellOp::ObjectResize { id, .. } => Some(id.clone()),
        _ => None,
    }));
    let homes = charts::shift_homes(key, objects, axis, at, count, insert);
    count_moved(homes.moved, &mut counted, applied);
    count_moved(ranges.moved, &mut counted, applied);
    Ok(changes
        .into_iter()
        .rev()
        .map(|ch| CellOp::ObjectMove {
            tab: Some(key.to_string()),
            id: ch.id,
            anchor: ch.from,
            to_tab: None,
            blocked: false,
            index: None,
            home: None,
        })
        .chain(sized)
        .chain(homes.undo)
        .chain(ranges.undo)
        .collect())
}

fn line_max(axis: Axis) -> u32 {
    match axis {
        Axis::Rows => MAX_ROWS,
        Axis::Cols => MAX_COLS,
    }
}

fn line_of(axis: Axis, (r, c): (u32, u32)) -> u32 {
    match axis {
        Axis::Rows => r,
        Axis::Cols => c,
    }
}

fn with_line(axis: Axis, (r, c): (u32, u32), v: u32) -> (u32, u32) {
    match axis {
        Axis::Rows => (v, c),
        Axis::Cols => (r, v),
    }
}

fn sizes_mut(grid: &mut Grid, axis: Axis) -> &mut BTreeMap<u32, u32> {
    match axis {
        Axis::Rows => &mut grid.row_heights,
        Axis::Cols => &mut grid.col_widths,
    }
}

fn line_op(axis: Axis, insert: bool, key: &str, at: u32, count: u32) -> CellOp {
    let tab = Some(key.to_string());
    match (axis, insert) {
        (Axis::Rows, true) => CellOp::InsertRows { tab, at, count },
        (Axis::Rows, false) => CellOp::DeleteRows { tab, at, count },
        (Axis::Cols, true) => CellOp::InsertCols { tab, at, count },
        (Axis::Cols, false) => CellOp::DeleteCols { tab, at, count },
    }
}

fn line_axis(axis: Axis) -> crate::coedit::dto::LineAxis {
    match axis {
        Axis::Rows => crate::coedit::dto::LineAxis::Rows,
        Axis::Cols => crate::coedit::dto::LineAxis::Cols,
    }
}

/// Link steps after lines moved: each link whose range changed or that went.
fn record_link_shifts(
    applied: &mut Applied,
    key: &str,
    before: &[crate::dto::ExtractLink],
    after: &[crate::dto::ExtractLink],
) {
    for old in before {
        match after.iter().find(|l| l.id == old.id) {
            Some(new) if new.range != old.range => {
                applied
                    .cur
                    .tail
                    .push(link_step(key, new, LinkAction::Updated))
            }
            Some(_) => {}
            None => applied
                .cur
                .tail
                .push(link_step(key, old, LinkAction::Removed)),
        }
    }
}

fn axis_word(axis: Axis) -> &'static str {
    match axis {
        Axis::Rows => "row",
        Axis::Cols => "column",
    }
}

/// The reference-shifting ops.
fn shifting(
    index: usize,
    op: &CellOp,
    key: &str,
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    applied: &mut Applied,
    objects: &mut ObjectMap,
) -> Result<Vec<CellOp>, OpFailure> {
    match op {
        CellOp::SetAll { range, input, .. } => {
            check_range(index, range)?;
            let grid = grid_mut(grids, key);
            let inv = vec![input_restore(key, grid, range)];
            // Hidden cells of a merge are skipped: only its top-left cell takes the input.
            let inside: Vec<CellRange> = grid
                .merges
                .iter()
                .filter(|m| merges::intersects(m, range))
                .copied()
                .collect();
            let mut changed = BTreeSet::new();
            for r in range.r0..=range.r1 {
                for c in range.c0..=range.c1 {
                    if merges::hidden_owner(&inside, r, c).is_some() {
                        continue;
                    }
                    let v = offset(input, i64::from(r - range.r0), i64::from(c - range.c0));
                    let old = grid.cells.get(&(r, c)).map_or("", |x| x.input.as_str());
                    if old != v {
                        changed.insert((r, c));
                    }
                    set_input(grid, r, c, &v);
                    touch(applied, key, (r, c));
                }
            }
            applied.cur.what = crate::coedit::steps::CellWhat::Text;
            applied.cur.cleared = input.is_empty();
            if changed.is_empty() {
                applied.cur.cells.remove(key);
            } else {
                applied.cur.cells.insert(key.to_string(), changed);
            }
            Ok(inv)
        }
        CellOp::Copy { src, dst, mode, .. } => {
            applied.cur.what = match mode {
                CopyMode::All => crate::coedit::steps::CellWhat::Both,
                CopyMode::Formats => crate::coedit::steps::CellWhat::Style,
                CopyMode::Formulas | CopyMode::Values => crate::coedit::steps::CellWhat::Text,
            };
            let source = source_grid(index, grids, env, &src.tab)?;
            check_range(index, &src.range)?;
            check_range(index, dst)?;
            let (sh, sw) = (
                src.range.r1 - src.range.r0 + 1,
                src.range.c1 - src.range.c0 + 1,
            );
            let (dh, dw) = (dst.r1 - dst.r0 + 1, dst.c1 - dst.c0 + 1);
            // A destination that holds whole copies of the source repeats it; any other
            // destination gets one copy at its top-left (Excel).
            let area = if dh % sh == 0 && dw % sw == 0 {
                *dst
            } else {
                CellRange {
                    r0: dst.r0,
                    c0: dst.c0,
                    r1: dst.r0.saturating_add(sh - 1),
                    c1: dst.c0.saturating_add(sw - 1),
                }
            };
            check_range(index, &area)?;
            let cells: BTreeMap<(u32, u32), GridCell> = cells_in(source, &src.range)
                .into_iter()
                .map(|k| (k, source.cells[&k].clone()))
                .collect();
            // `all` and `formats` carry the merges inside the source to every repetition.
            let carries = matches!(mode, CopyMode::All | CopyMode::Formats);
            let src_merges: Vec<CellRange> = if carries {
                source
                    .merges
                    .iter()
                    .filter(|m| merges::contains(&src.range, m))
                    .copied()
                    .collect()
            } else {
                Vec::new()
            };
            let values = env.values.get(&src.tab);
            // Cells of a pivot give their values whatever the mode (G4); formats leave them out.
            let list = objects.get(&src.tab).map_or(&[][..], Vec::as_slice);
            let mut pivot_cells = BTreeMap::new();
            if *mode != CopyMode::Formats {
                pivot_cells = match env.pivots.copied(&src.tab, list, &src.range) {
                    Ok(cells) => cells,
                    Err(why) => {
                        refuse_pivot(index, Some(why))?;
                        BTreeMap::new()
                    }
                };
            }
            let mut pasted: BTreeMap<&str, u64> = BTreeMap::new();
            let grid = grid_mut(grids, key);
            let mut inv = Vec::new();
            let mut old_dst = Vec::new();
            let mut new_merges = Vec::new();
            if carries {
                refuse_partial(index, &grid.merges, &area, "paste")?;
                old_dst = grid
                    .merges
                    .iter()
                    .filter(|m| merges::contains(&area, m))
                    .copied()
                    .collect();
                for tr in (0..=area.r1 - area.r0).step_by(sh as usize) {
                    for tc in (0..=area.c1 - area.c0).step_by(sw as usize) {
                        new_merges.extend(src_merges.iter().map(|m| CellRange {
                            r0: area.r0 + tr + (m.r0 - src.range.r0),
                            c0: area.c0 + tc + (m.c0 - src.range.c0),
                            r1: area.r0 + tr + (m.r1 - src.range.r0),
                            c1: area.c0 + tc + (m.c1 - src.range.c0),
                        }));
                    }
                }
                if !old_dst.is_empty() || !new_merges.is_empty() {
                    inv.push(unmerge_op(key, area));
                }
            }
            inv.push(input_restore(key, grid, &area));
            if carries {
                inv.extend(style_restore(key, grid, &area));
            }
            for r in area.r0..=area.r1 {
                for c in area.c0..=area.c1 {
                    let from = (
                        src.range.r0 + (r - area.r0) % sh,
                        src.range.c0 + (c - area.c0) % sw,
                    );
                    if let Some(seen) = pivot_cells.get(&from) {
                        set_input(grid, r, c, &seen.input);
                        touch(applied, key, (r, c));
                        if let Some(id) = &seen.data_of {
                            *pasted.entry(id.as_str()).or_default() += 1;
                        }
                        continue;
                    }
                    let cell = cells.get(&from).cloned().unwrap_or_default();
                    let (dr, dc) = (
                        i64::from(r) - i64::from(from.0),
                        i64::from(c) - i64::from(from.1),
                    );
                    match mode {
                        CopyMode::All => {
                            put_cell(grid, (r, c), offset(&cell.input, dr, dc), cell.style)
                        }
                        CopyMode::Formulas => {
                            set_input(grid, r, c, &offset(&cell.input, dr, dc));
                        }
                        CopyMode::Formats => {
                            let e = grid.cells.entry((r, c)).or_default();
                            e.style = cell.style;
                            if e.input.is_empty() && e.style.is_default() {
                                grid.cells.remove(&(r, c));
                            }
                        }
                        CopyMode::Values => {
                            let v = if cell.input.starts_with('=') {
                                let derived = env.pivots.derived.get(&src.tab);
                                if let Some(id) = derived.and_then(|m| m.get(&from)) {
                                    *pasted.entry(id.as_str()).or_default() += 1;
                                }
                                values
                                    .and_then(|m| m.get(&from))
                                    .cloned()
                                    .unwrap_or_default()
                            } else {
                                cell.input
                            };
                            set_input(grid, r, c, &v);
                        }
                    }
                    touch(applied, key, (r, c));
                }
            }
            if carries {
                if !old_dst.is_empty() || !new_merges.is_empty() {
                    grid.merges.retain(|m| !merges::contains(&area, m));
                    grid.merges.extend(new_merges.iter().copied());
                    merges::normalise(&mut grid.merges);
                    if grid.merges.len() > merges::MAX_MERGES {
                        return Err(invalid(
                            index,
                            "A sheet tab can hold at most 10,000 merged areas.",
                        ));
                    }
                    let mut cleared = Vec::new();
                    clear_hidden(grid, &new_merges, |k| cleared.push(k));
                    for k in cleared {
                        touch(applied, key, k);
                    }
                    let sorted = |list: &[CellRange]| {
                        let mut v = list.to_vec();
                        v.sort_by_key(|m| (m.r0, m.c0, m.r1, m.c1));
                        v
                    };
                    if sorted(&new_merges) != sorted(&old_dst) {
                        applied.cur.head.push(Step::Merged {
                            tab: key.to_string(),
                            added: new_merges.clone(),
                            removed: old_dst.clone(),
                        });
                    }
                }
                inv.extend(old_dst.iter().map(|m| merge_op(key, *m)));
            } else {
                refuse_hidden(index, &grid.merges, &area, |r, c| has_input(grid, r, c))?;
            }
            let pastes = pasted.into_iter().map(|(pivot, cells)| PivotPaste {
                index,
                tab: key.to_string(),
                pivot: pivot.to_string(),
                cells,
            });
            applied.pivot_pastes.extend(pastes);
            Ok(inv)
        }
        CellOp::Move { src, dst, .. } => {
            source_grid(index, grids, env, &src.tab)?;
            check_range(index, &src.range)?;
            let list = objects.get(&src.tab).map_or(&[][..], Vec::as_slice);
            let why = env.pivots.refuse_source(list, &src.range, "moved");
            refuse_pivot(index, why)?;
            let to_rect = CellRange {
                r0: dst.r,
                c0: dst.c,
                r1: dst.r.saturating_add(src.range.r1 - src.range.r0),
                c1: dst.c.saturating_add(src.range.c1 - src.range.c0),
            };
            check_range(index, &to_rect)?;
            let (dr, dc) = (
                i64::from(dst.r) - i64::from(src.range.r0),
                i64::from(dst.c) - i64::from(src.range.c0),
            );
            if src.tab == key && dr == 0 && dc == 0 {
                return Ok(Vec::new());
            }
            applied.cur.what = crate::coedit::steps::CellWhat::Text;
            applied.cur.head.push(Step::Move {
                from: src.tab.clone(),
                src: src.range,
                to: key.to_string(),
                dst: *dst,
            });
            // Merges inside the source move with it; merges the destination covers go.
            let moved_merges: Vec<CellRange> = {
                let s = grid_mut(grids, &src.tab);
                refuse_partial(index, &s.merges, &src.range, "move")?;
                s.merges
                    .iter()
                    .filter(|m| merges::contains(&src.range, m))
                    .copied()
                    .collect()
            };
            let old_dst: Vec<CellRange> = {
                let d = grid_mut(grids, key);
                let staying: Vec<CellRange> = d
                    .merges
                    .iter()
                    .filter(|m| !(src.tab == key && moved_merges.contains(m)))
                    .copied()
                    .collect();
                refuse_partial(index, &staying, &to_rect, "move")?;
                staying
                    .into_iter()
                    .filter(|m| merges::contains(&to_rect, m))
                    .collect()
            };
            let any_merges = !moved_merges.is_empty() || !old_dst.is_empty();
            let from = name_of(env, &src.tab).to_string();
            let to = name_of(env, key).to_string();
            let edit = Edit::Move {
                from: &from,
                src: src.range,
                to: &to,
                dr,
                dc,
            };
            let mut inv = {
                let s = grid_mut(grids, &src.tab);
                let mut v = Vec::new();
                if any_merges {
                    v.push(unmerge_op(key, to_rect));
                    v.push(unmerge_op(&src.tab, src.range));
                }
                v.push(input_restore(&src.tab, s, &src.range));
                v.extend(style_restore(&src.tab, s, &src.range));
                let d = grid_mut(grids, key);
                v.push(input_restore(key, d, &to_rect));
                v.extend(style_restore(key, d, &to_rect));
                v
            };
            let lifted = links::lift(grid_mut(grids, &src.tab), &src.range);
            let lifted_links: Vec<crate::dto::ExtractLink> =
                lifted.iter().map(|r| r.link.clone()).collect();
            let covered_links: Vec<crate::dto::ExtractLink> = grid_mut(grids, key)
                .extracts
                .iter()
                .filter(|l| merges::contains(&to_rect, &l.range))
                .cloned()
                .collect();
            let covered = links::cleared(grid_mut(grids, key), key, &to_rect);
            let moved: Vec<((u32, u32), GridCell)> = {
                let s = grid_mut(grids, &src.tab);
                cells_in(s, &src.range)
                    .into_iter()
                    .filter_map(|k| s.cells.remove(&k).map(|cell| (k, cell)))
                    .collect()
            };
            for (k, _) in &moved {
                touch(applied, &src.tab, *k);
            }
            // Formulas pointing at the moved cells follow them; the overwritten ones break.
            inv.extend(rewrite_all(grids, env, &edit, applied, |t, pos| {
                t == key && in_rect(pos, &to_rect)
            }));
            let grid = grid_mut(grids, key);
            for k in cells_in(grid, &to_rect) {
                grid.cells.remove(&k);
                touch(applied, key, k);
            }
            for ((r, c), mut cell) in moved {
                let mut changed_formula = false;
                if let Some(v) = shift::rewrite(&cell.input, &from, &edit) {
                    cell.input = v;
                    changed_formula = true;
                }
                if src.tab != key {
                    if let Some(v) =
                        shift::rewrite(&cell.input, &from, &Edit::Qualify { tab: &from })
                    {
                        cell.input = v;
                        changed_formula = true;
                    }
                }
                let pos = ((i64::from(r) + dr) as u32, (i64::from(c) + dc) as u32);
                grid.cells.insert(pos, cell);
                touch(applied, key, pos);
                if changed_formula {
                    touch_rewrote(applied, key, pos);
                }
            }
            if any_merges {
                let shifted = |m: &CellRange| CellRange {
                    r0: (i64::from(m.r0) + dr) as u32,
                    c0: (i64::from(m.c0) + dc) as u32,
                    r1: (i64::from(m.r1) + dr) as u32,
                    c1: (i64::from(m.c1) + dc) as u32,
                };
                let shifted_merges: Vec<CellRange> = moved_merges.iter().map(&shifted).collect();
                let s = grid_mut(grids, &src.tab);
                s.merges.retain(|m| !moved_merges.contains(m));
                let d = grid_mut(grids, key);
                d.merges.retain(|m| !old_dst.contains(m));
                d.merges.extend(shifted_merges.iter().copied());
                merges::normalise(&mut d.merges);
                let sorted = |list: &[CellRange]| {
                    let mut v = list.to_vec();
                    v.sort_by_key(|m| (m.r0, m.c0, m.r1, m.c1));
                    v
                };
                if !moved_merges.is_empty() {
                    applied.cur.head.push(Step::Unmerged {
                        tab: src.tab.clone(),
                        ranges: moved_merges.clone(),
                    });
                }
                if (!shifted_merges.is_empty() || !old_dst.is_empty())
                    && sorted(&shifted_merges) != sorted(&old_dst)
                {
                    applied.cur.head.push(Step::Merged {
                        tab: key.to_string(),
                        added: shifted_merges,
                        removed: old_dst.clone(),
                    });
                }
                if d.merges.len() > merges::MAX_MERGES {
                    return Err(invalid(
                        index,
                        "A sheet tab can hold at most 10,000 merged areas.",
                    ));
                }
                inv.extend(moved_merges.iter().map(|m| merge_op(&src.tab, *m)));
                inv.extend(old_dst.iter().map(|m| merge_op(key, *m)));
            }
            let way = (src.tab.as_str(), key);
            let landed = links::land(grid_mut(grids, key), lifted, covered, way, (dr, dc));
            inv.extend(landed.map_err(|r| invalid(index, r))?);
            let landed_now = grid_mut(grids, key).extracts.clone();
            for old in &lifted_links {
                let Some(new) = landed_now.iter().find(|l| l.id == old.id) else {
                    continue;
                };
                if src.tab == key {
                    if new.range != old.range {
                        applied
                            .cur
                            .tail
                            .push(link_step(key, new, LinkAction::Updated));
                    }
                } else {
                    applied
                        .cur
                        .tail
                        .push(link_step(&src.tab, old, LinkAction::Removed));
                    applied
                        .cur
                        .tail
                        .push(link_step(key, new, LinkAction::Added));
                }
            }
            for old in &covered_links {
                if !landed_now.iter().any(|l| l.id == old.id) {
                    applied
                        .cur
                        .tail
                        .push(link_step(key, old, LinkAction::Removed));
                }
            }
            applied.tabs.insert(src.tab.clone());
            inv.extend(cond_ops::follow_block(grids, env, src, key, dr, dc));
            let block = Edit::Move {
                from: &src.tab,
                src: src.range,
                to: key,
                dr,
                dc,
            };
            let ranges = charts::follow_ranges(objects, &block, None);
            let ranges = ranges.map_err(|r| invalid(index, r))?;
            count_moved(ranges.moved, &mut BTreeSet::new(), applied);
            inv.extend(ranges.undo);
            applied.cur.cells = std::mem::take(&mut applied.cur.rewrote);
            applied.cur.what = crate::coedit::steps::CellWhat::Rewrite;
            Ok(inv)
        }
        CellOp::Fill {
            src, dst, series, ..
        } => {
            applied.cur.what = crate::coedit::steps::CellWhat::Both;
            let list = objects.get(key).map_or(&[][..], Vec::as_slice);
            let why = env.pivots.refuse_source(list, src, "filled from");
            refuse_pivot(index, why)?;
            let grid = grid_mut(grids, key);
            refuse_partial(index, &grid.merges, src, "fill")?;
            refuse_partial(index, &grid.merges, dst, "fill")?;
            let inv = fill(index, key, grid, src, dst, *series, applied)?;
            refuse_hidden(index, &grid.merges, dst, |r, c| has_input(grid, r, c))?;
            Ok(inv)
        }
        CellOp::InsertRows { at, count, .. } => insert_lines(
            index,
            key,
            Axis::Rows,
            *at,
            *count,
            grids,
            env,
            applied,
            objects,
        ),
        CellOp::InsertCols { at, count, .. } => insert_lines(
            index,
            key,
            Axis::Cols,
            *at,
            *count,
            grids,
            env,
            applied,
            objects,
        ),
        CellOp::DeleteRows { at, count, .. } => delete_lines(
            index,
            key,
            Axis::Rows,
            *at,
            *count,
            grids,
            env,
            applied,
            objects,
        ),
        CellOp::DeleteCols { at, count, .. } => delete_lines(
            index,
            key,
            Axis::Cols,
            *at,
            *count,
            grids,
            env,
            applied,
            objects,
        ),
        _ => unreachable!("one-tab ops are applied by `one_tab`"),
    }
}

/// 409 `object_overlap` for (the pivot's name, the sentence).
fn refuse_pivot(index: usize, why: Option<(String, String)>) -> Result<(), OpFailure> {
    match why {
        None => Ok(()),
        Some((object, reason)) => Err(OpFailure::ObjectOverlap {
            index,
            object: Some(object),
            reason,
        }),
    }
}

/// The sheet-tab grid a `copy` or `move` reads from.
fn source_grid<'g>(
    index: usize,
    grids: &'g mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    tab: &str,
) -> Result<&'g mut Grid, OpFailure> {
    if env.data_tabs.contains(tab) {
        return Err(invalid(
            index,
            "Copy from a data tab with set_range and from_data_tab",
        ));
    }
    grids
        .get_mut(tab)
        .map(|g| &mut **g)
        .ok_or_else(|| invalid(index, format!("No sheet tab `{tab}` in this workbook")))
}

#[allow(clippy::too_many_arguments)]
fn insert_lines(
    index: usize,
    key: &str,
    axis: Axis,
    at: u32,
    count: u32,
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    applied: &mut Applied,
    objects: &mut ObjectMap,
) -> Result<Vec<CellOp>, OpFailure> {
    let max = line_max(axis);
    if count == 0 || at >= max {
        return Err(invalid(
            index,
            format!("Insert {count} at {at} is outside the sheet"),
        ));
    }
    let pushed_off = |v: u32| v >= at && u64::from(v) + u64::from(count) >= u64::from(max);
    let lines = grid_mut(grids, key);
    let anchors = shift_objects(
        index, objects, key, axis, at, count, true, applied, env.pivots, lines,
    )?;
    let grid = grid_mut(grids, key);
    if grid.cells.keys().any(|p| pushed_off(line_of(axis, *p)))
        || sizes_mut(grid, axis).keys().any(|v| pushed_off(*v))
        || grid
            .merges
            .iter()
            .any(|m| pushed_off(merge_lines(axis, m).1))
        || links::pushed_off(grid, axis, pushed_off)
    {
        return Err(invalid(
            index,
            format!(
                "Inserting would push filled cells past the last {} of the sheet",
                axis_word(axis)
            ),
        ));
    }
    applied.cur.head.push(Step::Insert {
        tab: key.to_string(),
        axis: line_axis(axis),
        at,
        count,
    });
    applied.cur.what = crate::coedit::steps::CellWhat::Text;
    let name = name_of(env, key).to_string();
    let edit = Edit::Insert {
        tab: &name,
        axis,
        at,
        count,
    };
    let restores = rewrite_all(grids, env, &edit, applied, |_, _| false);
    let grid = grid_mut(grids, key);
    let old = std::mem::take(&mut grid.cells);
    for (p, cell) in old {
        let v = line_of(axis, p);
        if v < at {
            grid.cells.insert(p, cell);
        } else {
            let np = with_line(axis, p, v + count);
            touch(applied, key, p);
            touch(applied, key, np);
            grid.cells.insert(np, cell);
        }
    }
    let sizes = sizes_mut(grid, axis);
    *sizes = std::mem::take(sizes)
        .into_iter()
        .map(|(v, s)| (if v >= at { v + count } else { v }, s))
        .collect();
    // The delete that undoes this shrinks grown merges back and moves moved ones back.
    grid.merges = merges::shift(&grid.merges, axis, at, count, true);
    let links_before = grid.extracts.clone();
    links::lines(grid, axis, at, count, true);
    record_link_shifts(applied, key, &links_before, &grid.extracts);
    let mut inv = vec![line_op(axis, false, key, at, count)];
    inv.extend(restores);
    inv.extend(anchors);
    inv.extend(cond_ops::follow_lines(
        grids, env, key, axis, at, count, true,
    ));
    if let Some(cells) = applied.cur.rewrote.remove(key) {
        let shifted: BTreeSet<(u32, u32)> = cells
            .into_iter()
            .map(|p| {
                let line = line_of(axis, p);
                if line >= at {
                    with_line(axis, p, line + count)
                } else {
                    p
                }
            })
            .collect();
        applied.cur.rewrote.insert(key.to_string(), shifted);
    }
    applied.cur.cells = std::mem::take(&mut applied.cur.rewrote);
    applied.cur.what = crate::coedit::steps::CellWhat::Rewrite;
    Ok(inv)
}

#[allow(clippy::too_many_arguments)]
fn delete_lines(
    index: usize,
    key: &str,
    axis: Axis,
    at: u32,
    count: u32,
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    applied: &mut Applied,
    objects: &mut ObjectMap,
) -> Result<Vec<CellOp>, OpFailure> {
    let max = line_max(axis);
    let end = at.checked_add(count).filter(|e| count > 0 && *e <= max);
    let Some(end) = end else {
        return Err(invalid(
            index,
            format!("Delete {count} at {at} is outside the sheet"),
        ));
    };
    applied.cur.head.push(Step::Delete {
        tab: key.to_string(),
        axis: line_axis(axis),
        at,
        count,
    });
    applied.cur.what = crate::coedit::steps::CellWhat::Text;
    let deleted = |v: u32| v >= at && v < end;
    let lines = grid_mut(grids, key);
    let anchors = shift_objects(
        index, objects, key, axis, at, count, false, applied, env.pivots, lines,
    )?;
    // The inverse puts the lines back, then their cells, styles and sizes, then the formulas
    // the delete rewrote.
    let mut inv = vec![line_op(axis, true, key, at, count)];
    let grid = grid_mut(grids, key);
    // Merges the delete crosses shrink or go; the inverse merges them back whole, last.
    let crossed: Vec<CellRange> = grid
        .merges
        .iter()
        .filter(|m| {
            let (lo, hi) = merge_lines(axis, m);
            lo < end && hi >= at
        })
        .copied()
        .collect();
    let links_back = links::crossed(grid, key, axis, at, end);
    let across = grid
        .cells
        .keys()
        .filter(|p| deleted(line_of(axis, **p)))
        .map(|p| line_of(other(axis), *p))
        .max();
    if let Some(across) = across {
        let block = match axis {
            Axis::Rows => CellRange {
                r0: at,
                c0: 0,
                r1: end - 1,
                c1: across,
            },
            Axis::Cols => CellRange {
                r0: 0,
                c0: at,
                r1: across,
                c1: end - 1,
            },
        };
        inv.push(input_restore(key, grid, &block));
        inv.extend(style_restore(key, grid, &block));
    }
    let old_sizes: BTreeMap<String, u32> = sizes_mut(grid, axis)
        .iter()
        .filter(|(v, _)| deleted(**v))
        .map(|(v, s)| (v.to_string(), *s))
        .collect();
    if !old_sizes.is_empty() {
        let tab = Some(key.to_string());
        inv.push(match axis {
            Axis::Rows => CellOp::Resize {
                tab,
                cols: None,
                rows: Some(old_sizes),
            },
            Axis::Cols => CellOp::Resize {
                tab,
                cols: Some(old_sizes),
                rows: None,
            },
        });
    }
    let name = name_of(env, key).to_string();
    let edit = Edit::Delete {
        tab: &name,
        axis,
        at,
        count,
    };
    inv.extend(rewrite_all(grids, env, &edit, applied, |t, p| {
        t == key && deleted(line_of(axis, p))
    }));
    let grid = grid_mut(grids, key);
    let old = std::mem::take(&mut grid.cells);
    for (p, cell) in old {
        let v = line_of(axis, p);
        if v < at {
            grid.cells.insert(p, cell);
        } else if v < end {
            touch(applied, key, p);
        } else {
            let np = with_line(axis, p, v - count);
            touch(applied, key, p);
            touch(applied, key, np);
            grid.cells.insert(np, cell);
        }
    }
    let sizes = sizes_mut(grid, axis);
    *sizes = std::mem::take(sizes)
        .into_iter()
        .filter(|(v, _)| !deleted(*v))
        .map(|(v, s)| (if v >= end { v - count } else { v }, s))
        .collect();
    grid.merges = merges::shift(&grid.merges, axis, at, count, false);
    inv.extend(crossed.into_iter().map(|m| merge_op(key, m)));
    let links_before = grid.extracts.clone();
    links::lines(grid, axis, at, count, false);
    record_link_shifts(applied, key, &links_before, &grid.extracts);
    inv.extend(links_back);
    inv.extend(anchors);
    inv.extend(cond_ops::follow_lines(
        grids, env, key, axis, at, count, false,
    ));
    if let Some(cells) = applied.cur.rewrote.remove(key) {
        let shifted: BTreeSet<(u32, u32)> = cells
            .into_iter()
            .filter(|p| {
                let line = line_of(axis, *p);
                !(line >= at && line < end)
            })
            .map(|p| {
                let line = line_of(axis, p);
                if line >= end {
                    with_line(axis, p, line - count)
                } else {
                    p
                }
            })
            .collect();
        applied.cur.rewrote.insert(key.to_string(), shifted);
    }
    applied.cur.cells = std::mem::take(&mut applied.cur.rewrote);
    applied.cur.what = crate::coedit::steps::CellWhat::Rewrite;
    Ok(inv)
}

/// The first and last line of a merge along `axis`.
fn merge_lines(axis: Axis, m: &CellRange) -> (u32, u32) {
    match axis {
        Axis::Rows => (m.r0, m.r1),
        Axis::Cols => (m.c0, m.c1),
    }
}

fn other(axis: Axis) -> Axis {
    match axis {
        Axis::Rows => Axis::Cols,
        Axis::Cols => Axis::Rows,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Down,
    Up,
    Right,
    Left,
}

/// Fill handle, Ctrl+D, Ctrl+R (spec §6.3, S2-9). `dst` is the whole range after the drag: it
/// extends `src` in one direction, or lies inside it (dragging back clears the rest).
fn fill(
    index: usize,
    key: &str,
    grid: &mut Grid,
    src: &CellRange,
    dst: &CellRange,
    series: bool,
    applied: &mut Applied,
) -> Result<Vec<CellOp>, OpFailure> {
    check_range(index, src)?;
    check_range(index, dst)?;
    if src == dst {
        return Ok(Vec::new());
    }
    if in_rect((dst.r0, dst.c0), src) && in_rect((dst.r1, dst.c1), src) {
        if (dst.r0, dst.c0) != (src.r0, src.c0) {
            return Err(invalid(
                index,
                "A fill inside its source must keep the source's top-left cell",
            ));
        }
        let inv = vec![input_restore(key, grid, src)];
        for k in cells_in(grid, src) {
            if !in_rect(k, dst) {
                set_input(grid, k.0, k.1, "");
                touch(applied, key, k);
            }
        }
        return Ok(inv);
    }
    let same_cols = dst.c0 == src.c0 && dst.c1 == src.c1;
    let same_rows = dst.r0 == src.r0 && dst.r1 == src.r1;
    let (dir, targets) = if same_cols && dst.r1 > src.r1 && dst.r0 >= src.r0 && dst.r0 <= src.r1 + 1
    {
        (
            Dir::Down,
            CellRange {
                r0: src.r1 + 1,
                ..*dst
            },
        )
    } else if same_cols && dst.r0 < src.r0 && dst.r1 <= src.r1 && dst.r1 + 1 >= src.r0 {
        (
            Dir::Up,
            CellRange {
                r1: src.r0 - 1,
                ..*dst
            },
        )
    } else if same_rows && dst.c1 > src.c1 && dst.c0 >= src.c0 && dst.c0 <= src.c1 + 1 {
        (
            Dir::Right,
            CellRange {
                c0: src.c1 + 1,
                ..*dst
            },
        )
    } else if same_rows && dst.c0 < src.c0 && dst.c1 <= src.c1 && dst.c1 + 1 >= src.c0 {
        (
            Dir::Left,
            CellRange {
                c1: src.c0 - 1,
                ..*dst
            },
        )
    } else {
        return Err(invalid(
            index,
            "The fill destination must extend the source down, up, right or left",
        ));
    };
    let mut inv = vec![input_restore(key, grid, &targets)];
    inv.extend(style_restore(key, grid, &targets));
    let vertical = matches!(dir, Dir::Down | Dir::Up);
    let lanes: Vec<u32> = if vertical {
        (src.c0..=src.c1).collect()
    } else {
        (src.r0..=src.r1).collect()
    };
    for lane in lanes {
        let at = |i: u32| if vertical { (i, lane) } else { (lane, i) };
        let (mut from, mut to): (Vec<u32>, Vec<u32>) = if vertical {
            (
                (src.r0..=src.r1).collect(),
                (targets.r0..=targets.r1).collect(),
            )
        } else {
            (
                (src.c0..=src.c1).collect(),
                (targets.c0..=targets.c1).collect(),
            )
        };
        if matches!(dir, Dir::Up | Dir::Left) {
            from.reverse();
            to.reverse();
        }
        let cells: Vec<((u32, u32), GridCell)> = from
            .iter()
            .map(|i| {
                let p = at(*i);
                (p, grid.cells.get(&p).cloned().unwrap_or_default())
            })
            .collect();
        let inputs: Vec<&str> = cells.iter().map(|(_, c)| c.input.as_str()).collect();
        let made = series::extend(&inputs, to.len(), series);
        let mut out = Vec::with_capacity(to.len());
        for (k, i) in to.iter().enumerate() {
            let t = at(*i);
            let (p, cell) = &cells[k % cells.len()];
            let input = match &made {
                Some(v) => v[k].clone(),
                None => offset(
                    &cell.input,
                    i64::from(t.0) - i64::from(p.0),
                    i64::from(t.1) - i64::from(p.1),
                ),
            };
            out.push((t, input, cell.style.clone()));
        }
        for (t, input, style) in out {
            put_cell(grid, t, input, style);
            touch(applied, key, t);
        }
    }
    Ok(inv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{BorderPreset, BorderStyle, CellAddr, CellSource, HAlign};
    use crate::sheet::content::hash;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    fn run(grids: &mut BTreeMap<String, Grid>, ops: &[CellOp]) -> Result<Applied, OpFailure> {
        let mut refs: BTreeMap<String, &mut Grid> =
            grids.iter_mut().map(|(k, v)| (k.clone(), v)).collect();
        apply(&mut refs, &BTreeSet::from(["d1".to_string()]), "t1", ops)
    }

    fn hashes(grids: &BTreeMap<String, Grid>) -> Vec<[u8; 32]> {
        grids.values().map(|g| hash(&g.to_content())).collect()
    }

    fn two_tabs() -> BTreeMap<String, Grid> {
        BTreeMap::from([
            ("t1".to_string(), Grid::default()),
            ("t2".to_string(), Grid::default()),
        ])
    }

    fn set(r: u32, c: u32, input: &str) -> CellOp {
        CellOp::Set {
            tab: None,
            r,
            c,
            input: input.into(),
        }
    }

    fn rng_range(rng: &mut StdRng) -> CellRange {
        let (r0, c0) = (rng.gen_range(0..6), rng.gen_range(0..4));
        CellRange {
            r0,
            c0,
            r1: r0 + rng.gen_range(0..3),
            c1: c0 + rng.gen_range(0..3),
        }
    }

    fn rng_patch(rng: &mut StdRng) -> StylePatch {
        let mut p = StylePatch::default();
        let pick = |rng: &mut StdRng| rng.gen_range(0..3);
        match pick(rng) {
            0 => {}
            1 => p.num_fmt = Some(None),
            _ => {
                p.num_fmt = Some(Some(
                    ["0.00", "#,##0", "0%"][rng.gen_range(0..3)].to_string(),
                ))
            }
        }
        for slot in [&mut p.b, &mut p.i, &mut p.u] {
            match pick(rng) {
                0 => {}
                1 => *slot = Some(None),
                _ => *slot = Some(Some(rng.gen_bool(0.5))),
            }
        }
        match pick(rng) {
            0 => {}
            1 => p.h = Some(None),
            _ => {
                p.h = Some(Some(
                    [HAlign::Left, HAlign::Center, HAlign::Right][rng.gen_range(0..3)],
                ))
            }
        }
        // G7a fields: reset or set, mixed-case colours (stored lower-case).
        match pick(rng) {
            0 => {}
            1 => p.fill = Some(None),
            _ => {
                p.fill = Some(Some(
                    ["#FDE68A", "#fde68a", "#000000"][rng.gen_range(0..3)].into(),
                ))
            }
        }
        match pick(rng) {
            0 => {}
            1 => p.size = Some(None),
            _ => p.size = Some(Some(serde_json::json!(rng.gen_range(6..=72)))),
        }
        match pick(rng) {
            0 => {}
            1 => p.font = Some(None),
            _ => p.font = Some(Some(FONTS[rng.gen_range(0..FONTS.len())].into())),
        }
        if rng.gen_bool(0.3) {
            p.strike = Some(Some(rng.gen_bool(0.5)));
        }
        match pick(rng) {
            0 => {}
            1 => p.borders = Some(None),
            _ => {
                p.borders = Some(Some(BordersPatch {
                    top: Some(rng.gen_bool(0.5).then(|| rng_side(rng))),
                    left: rng.gen_bool(0.5).then(|| Some(rng_side(rng))),
                    ..Default::default()
                }))
            }
        }
        p
    }

    fn rng_side(rng: &mut StdRng) -> BorderSide {
        BorderSide {
            style: [BorderStyle::Thin, BorderStyle::Double][rng.gen_range(0..2)],
            color: ["#00FF00", "#112233"][rng.gen_range(0..2)].into(),
        }
    }

    fn rng_op(rng: &mut StdRng) -> CellOp {
        let tab = if rng.gen_bool(0.3) {
            Some("t2".to_string())
        } else {
            None
        };
        let input = |rng: &mut StdRng| {
            ["", "1", "abc", "=A1+1", "=t2!A1", "'=x"][rng.gen_range(0..6)].to_string()
        };
        match rng.gen_range(0..14) {
            0 => CellOp::Set {
                tab,
                r: rng.gen_range(0..1200),
                c: rng.gen_range(0..30),
                input: input(rng),
            },
            1 => {
                let (h, w) = (rng.gen_range(1..4), rng.gen_range(1..4));
                CellOp::SetRange {
                    tab,
                    r: rng.gen_range(0..6),
                    c: rng.gen_range(0..4),
                    inputs: (0..h)
                        .map(|_| (0..w).map(|_| input(rng)).collect())
                        .collect(),
                    from_data_tab: None,
                }
            }
            2 => CellOp::Clear {
                tab,
                range: rng_range(rng),
                what: [ClearWhat::Contents, ClearWhat::Formats, ClearWhat::All]
                    [rng.gen_range(0..3)],
            },
            3 if rng.gen_bool(0.4) => {
                let preset = [
                    BorderPreset::All,
                    BorderPreset::Outer,
                    BorderPreset::Inner,
                    BorderPreset::Horizontal,
                    BorderPreset::Vertical,
                    BorderPreset::Top,
                    BorderPreset::Bottom,
                    BorderPreset::Left,
                    BorderPreset::Right,
                    BorderPreset::None,
                ][rng.gen_range(0..10)];
                CellOp::Borders {
                    tab,
                    range: rng_range(rng),
                    preset,
                    side: (preset != BorderPreset::None).then(|| rng_side(rng)),
                }
            }
            3 => CellOp::Format {
                tab,
                range: rng_range(rng),
                style: rng_patch(rng),
            },
            4 => {
                let sizes = |rng: &mut StdRng| -> Option<BTreeMap<String, u32>> {
                    rng.gen_bool(0.6).then(|| {
                        (0..rng.gen_range(1..3))
                            .map(|_| {
                                (
                                    rng.gen_range(0..40u32).to_string(),
                                    [0, 21, 50, 120, 300][rng.gen_range(0..5)],
                                )
                            })
                            .collect()
                    })
                };
                CellOp::Resize {
                    tab,
                    cols: sizes(rng),
                    rows: sizes(rng),
                }
            }
            5 => CellOp::Freeze {
                tab,
                rows: rng.gen_range(0..4),
                columns: rng.gen_range(0..3),
            },
            6 => CellOp::SetAll {
                tab,
                range: rng_range(rng),
                input: input(rng),
            },
            7 => CellOp::Copy {
                tab,
                src: CellSource {
                    tab: ["t1", "t2"][rng.gen_range(0..2)].to_string(),
                    range: rng_range(rng),
                },
                dst: rng_range(rng),
                mode: [CopyMode::All, CopyMode::Values, CopyMode::Formulas][rng.gen_range(0..3)],
            },
            8 => CellOp::Move {
                tab,
                src: CellSource {
                    tab: ["t1", "t2"][rng.gen_range(0..2)].to_string(),
                    range: rng_range(rng),
                },
                dst: CellAddr {
                    r: rng.gen_range(0..6),
                    c: rng.gen_range(0..4),
                },
            },
            9 => {
                let src = rng_range(rng);
                let k = rng.gen_range(0..4);
                let dst = match rng.gen_range(0..3) {
                    0 => CellRange {
                        r1: src.r1 + k,
                        ..src
                    },
                    1 => CellRange {
                        c1: src.c1 + k,
                        ..src
                    },
                    _ => CellRange {
                        r1: src.r0,
                        c1: src.c0,
                        ..src
                    },
                };
                CellOp::Fill {
                    tab,
                    src,
                    dst,
                    series: rng.gen_bool(0.5),
                }
            }
            n => {
                let (at, count) = (rng.gen_range(0..8), rng.gen_range(1..3));
                match n {
                    10 => CellOp::InsertRows { tab, at, count },
                    11 => CellOp::DeleteRows { tab, at, count },
                    12 => CellOp::InsertCols { tab, at, count },
                    _ => CellOp::DeleteCols { tab, at, count },
                }
            }
        }
    }

    #[test]
    fn random_op_sequences_then_their_inverse_restore_the_original_hash() {
        for seed in 0..300u64 {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut grids = two_tabs();
            // A non-empty starting point.
            let warmup: Vec<CellOp> = (0..rng.gen_range(0..12))
                .map(|_| rng_op(&mut rng))
                .collect();
            run(&mut grids, &warmup).unwrap();
            let before = hashes(&grids);
            let ops: Vec<CellOp> = (0..rng.gen_range(1..15))
                .map(|_| rng_op(&mut rng))
                .collect();
            let applied = run(&mut grids, &ops).unwrap();
            run(&mut grids, &applied.inverse).unwrap();
            assert_eq!(hashes(&grids), before, "seed {seed}: ops {ops:?}");
        }
    }

    #[test]
    fn inverse_of_format_resets_fields_the_cell_did_not_have() {
        let mut grids = two_tabs();
        run(&mut grids, &[set(0, 0, "1")]).unwrap();
        let before = hashes(&grids);
        let fmt = CellOp::Format {
            tab: None,
            range: one(0, 0),
            style: StylePatch {
                b: Some(Some(true)),
                num_fmt: Some(Some("0.00".into())),
                ..Default::default()
            },
        };
        let applied = run(&mut grids, &[fmt]).unwrap();
        match &applied.inverse[0] {
            CellOp::Format { style, .. } => {
                assert_eq!(style.b, Some(Some(false)));
                assert_eq!(
                    style.num_fmt,
                    Some(None),
                    "an explicit null reset, not an absent field"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        run(&mut grids, &applied.inverse).unwrap();
        assert_eq!(hashes(&grids), before);
    }

    #[test]
    fn set_with_empty_input_clears_contents_and_keeps_the_style() {
        let mut grids = two_tabs();
        let bold = CellOp::Format {
            tab: None,
            range: one(2, 2),
            style: StylePatch {
                b: Some(Some(true)),
                ..Default::default()
            },
        };
        run(&mut grids, &[set(2, 2, "x"), bold, set(2, 2, "")]).unwrap();
        let cell = &grids["t1"].cells[&(2, 2)];
        assert_eq!(cell.input, "");
        assert!(cell.style.b);
    }

    #[test]
    fn a_data_tab_or_unknown_tab_is_refused_with_the_op_index() {
        let mut grids = two_tabs();
        let err = run(
            &mut grids,
            &[
                set(0, 0, "1"),
                CellOp::Set {
                    tab: Some("d1".into()),
                    r: 0,
                    c: 0,
                    input: "x".into(),
                },
            ],
        )
        .unwrap_err();
        assert_eq!(
            err,
            invalid(1, "This is a data tab; edit its cells in the source")
        );
        let err = run(
            &mut grids,
            &[CellOp::Set {
                tab: Some("zz".into()),
                r: 0,
                c: 0,
                input: "x".into(),
            }],
        )
        .unwrap_err();
        assert!(
            matches!(err, OpFailure::Invalid { index: 0, ref reason } if reason.contains("zz"))
        );
    }

    #[test]
    fn out_of_sheet_and_reversed_ranges_are_invalid() {
        let mut grids = two_tabs();
        assert!(matches!(
            run(&mut grids, &[set(MAX_ROWS, 0, "x")]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
        assert!(matches!(
            run(&mut grids, &[set(0, MAX_COLS, "x")]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
        let rev = CellOp::Clear {
            tab: None,
            range: CellRange {
                r0: 3,
                c0: 0,
                r1: 1,
                c1: 0,
            },
            what: ClearWhat::All,
        };
        assert!(matches!(
            run(&mut grids, &[rev]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
    }

    #[test]
    fn insert_rows_rewrites_refs_on_other_tabs_and_its_inverse_restores_them() {
        let mut grids = two_tabs();
        let t2 = |op: CellOp| match op {
            CellOp::Set { r, c, input, .. } => CellOp::Set {
                tab: Some("t2".into()),
                r,
                c,
                input,
            },
            _ => unreachable!(),
        };
        run(&mut grids, &[set(0, 0, "1"), t2(set(0, 0, "=t1!A1+A1"))]).unwrap();
        let before = hashes(&grids);
        let applied = run(
            &mut grids,
            &[CellOp::InsertRows {
                tab: None,
                at: 0,
                count: 2,
            }],
        )
        .unwrap();
        assert_eq!(grids["t1"].cells[&(2, 0)].input, "1");
        assert_eq!(grids["t2"].cells[&(0, 0)].input, "=t1!A3+A1");
        assert_eq!(applied.tabs, BTreeSet::from(["t1".into(), "t2".into()]));
        run(&mut grids, &applied.inverse).unwrap();
        assert_eq!(hashes(&grids), before);
    }

    #[test]
    fn touched_counts_areas_and_paste_sizes() {
        let ops = vec![
            set(0, 0, "1"),
            CellOp::SetRange {
                tab: None,
                r: 0,
                c: 0,
                inputs: vec![vec!["a".into(); 3]; 2],
                from_data_tab: None,
            },
            CellOp::Clear {
                tab: None,
                range: CellRange {
                    r0: 0,
                    c0: 0,
                    r1: 99,
                    c1: 9,
                },
                what: ClearWhat::All,
            },
            CellOp::Freeze {
                tab: None,
                rows: 1,
                columns: 0,
            },
        ];
        assert_eq!(cells_touched(&ops), 1 + 6 + 1000);
    }
}
