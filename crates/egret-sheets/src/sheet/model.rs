//! One IronCalc model per workbook and viewer session (S2 spec §4.4).
//!
//! The model holds every sheet tab (named as the tab, in doc order) plus the very-hidden sheet
//! `__x`. The tabs' [`Grid`]s are the source of truth for inputs and styles; IronCalc only
//! evaluates. A formula the whitelist refuses is evaluated as `=#NAME?` / `=#REF!` (the typed
//! text is kept in the grid), so dependents see the error and the refused function never runs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use ironcalc_base::cell::CellValue;
use ironcalc_base::types::{CellType, SheetState, Style};
use ironcalc_base::Model;

use crate::dto::{Cell, CellRange, CellStyle, SheetCell, SheetFrozen, SheetSnapshot};
use crate::sheet::cond_cells::CondMemo;
use crate::sheet::content::{Grid, GridCell, StyleAttrs};
use crate::sheet::cost;
use crate::sheet::lift::{self, LiftEnv, LiftState};
use crate::sheet::overlay::SheetOverlays;
use crate::sheet::unknown::UnknownCells;
use crate::sheet::whitelist::{self, HIDDEN_SHEET};

/// Cells a snapshot carries before it is `truncated` (spec §7.1).
pub const SNAPSHOT_MAX_CELLS: usize = 50_000;

/// One sheet tab of the model.
#[derive(Debug, Clone)]
pub struct ModelTab {
    pub key: String,
    pub name: String,
    pub sheet: u32,
    pub grid: Grid,
}

/// Computed value and formatted text of one cell.
pub(super) type Computed = (Cell, Option<String>);

/// The cells a TEXT call reads its format from, by formula cell `(sheet, row, col)`.
type TextFormatRefs = HashMap<(u32, u32, u32), Vec<(u32, u32, u32)>>;

pub struct SheetModel {
    pub(super) model: Model<'static>,
    pub(super) tabs: Vec<ModelTab>,
    /// IronCalc sheet names in model order, the hidden sheet last. A tab's stored name when
    /// IronCalc and the tab-name rules accept it, else an internal name (see [`internal_name`]).
    pub(super) names: Vec<String>,
    /// Sentences for cells whose formula the whitelist replaced, by (sheet, row, col).
    pub(super) notes: HashMap<(u32, u32, u32), String>,
    /// The cells a TEXT call reads its format from, for formulas whose format argument is a
    /// reference instead of a typed string, by (sheet, row, col).
    text_formats: TextFormatRefs,
    /// Last computed value of every grid cell, to report what an edit changed.
    values: HashMap<(u32, u32, u32), Computed>,
    /// Pivot output shown on each sheet (G4), by model sheet index. Never part of a grid.
    pub(super) overlays: BTreeMap<u32, SheetOverlays>,
    /// Cells a pivot without a result may fill, and the formulas held because of them (G4).
    pub(super) unknown: UnknownCells,
    /// Cells [`Self::set_overlays`] changed that no [`Self::sync`] has reported yet.
    pub(super) unreported: BTreeSet<(u32, u32, u32)>,
    /// Data-tab lift state (spec §6.4); empty when the workbook has no data tab.
    pub(super) lift: LiftState,
    /// Real formulas of cells that panicked IronCalc and are set aside as `#NUM!` in the
    /// IronCalc model only (the grid keeps the user's input). Retried on every evaluation.
    pub(super) quarantined: BTreeMap<(u32, u32, u32), String>,
    /// Full IronCalc evaluations run so far (tests pin the quarantine's cost with it).
    evaluations: usize,
    /// The evaluation count at which the running quarantine's budget is spent.
    quarantine_end: usize,
    /// Weighted calls of every formula fed to IronCalc, with the input fed (G6 T2).
    pub(super) costs: HashMap<(u32, u32, u32), Costed>,
    /// Formulas the cost guard set aside as `#NUM!` in the IronCalc model only: the input to
    /// feed back once the workbook fits, and the note the cell had before.
    pub(super) too_costly: BTreeMap<(u32, u32, u32), (String, Option<String>)>,
    /// Cells written since the last evaluation that did not panic: where the quarantine looks
    /// first.
    dirty: BTreeSet<(u32, u32, u32)>,
    /// What the colours of this viewer were worked out from (G7b).
    pub(super) cond: CondMemo,
    /// Something was put into IronCalc that no evaluation has seen yet.
    pub(super) stale: bool,
    /// Digest of the workbook's data sources (`doc::data_sources`) the model's lifts were built
    /// from: a table that came, went or changed makes a new model, never an advance.
    sources: String,
}

/// A fed formula's weighted calls ([`cost::Call`]) and the input IronCalc holds for it.
#[derive(Debug, Clone)]
pub(super) struct Costed {
    calls: Vec<cost::Call>,
    fed: String,
}

impl std::fmt::Debug for SheetModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SheetModel")
            .field("tabs", &self.tabs)
            .finish_non_exhaustive()
    }
}

/// Note on a cell whose date arguments panic IronCalc.
pub(super) const DATE_OUT_OF_RANGE: &str = "A date in this formula is out of range";

/// Note on a cell whose formula panics IronCalc for another reason.
pub(super) const CALCULATION_FAILED: &str = "This formula could not be calculated";

/// Functions whose out-of-range dates panic IronCalc 0.9.1: their cells get
/// [`DATE_OUT_OF_RANGE`], any other panicking cell [`CALCULATION_FAILED`].
const DATE_BUILDERS: [&str; 4] = ["DATE(", "EDATE(", "EOMONTH(", "DATEVALUE("];

/// Bisection rounds the quarantine runs before it sets aside a whole group (2^20 groups is
/// more than the 200,000 cells a workbook holds).
const MAX_QUARANTINE_ROUNDS: u32 = 20;

/// Extra IronCalc evaluations one build or one edit may spend finding panicking cells. Past
/// it, the formulas not yet proven fine stay set aside with [`NOT_CALCULATED`].
const QUARANTINE_BUDGET: usize = 64;

/// Note on a cell the quarantine set aside unproven because its budget ran out.
pub(super) const NOT_CALCULATED: &str =
    "This formula was not calculated: too many formulas in this workbook fail to calculate";

/// What a set-aside formula evaluates to in the IronCalc model: `#NUM!`.
const QUARANTINE_SUBSTITUTE: &str = "=SQRT(-1)";

/// What a formula the cost guard refuses evaluates to in the IronCalc model.
const TOO_COSTLY_SUBSTITUTE: &str = "=#NUM!";

fn ic(e: String) -> String {
    format!("sheet model: {e}")
}

/// Decimal text of a number: the shortest form that round-trips.
fn number_text(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    format!("{n}")
}

/// The number a cell input holds when it is a plain typed number (`1E9`, `-5`, `0.5`); `None`
/// for formulas, text, dates and anything IronCalc might read differently.
fn typed_number(input: &str) -> Option<f64> {
    if input.starts_with('=') {
        return None;
    }
    input.trim().parse::<f64>().ok()
}

/// A computed value as an input that gives the same value; `pivot`: it is a pivot's, where text
/// that looks like an error or a function is text.
pub(super) fn as_input(v: Option<&Cell>, pivot: bool) -> String {
    match v {
        Some(Cell::N { v } | Cell::D { v } | Cell::Ts { v } | Cell::E { v, .. }) => v.clone(),
        Some(Cell::B { v }) => if *v { "TRUE" } else { "FALSE" }.to_string(),
        Some(Cell::S { v }) if pivot && v.starts_with(['@', '#']) => format!("'{v}"),
        Some(Cell::S { v }) => value_text(v),
        Some(Cell::Null) | None => String::new(),
    }
}

/// Whether IronCalc reads this input as a formula rather than a value.
fn is_formula_input(input: &str) -> bool {
    if let Some(body) = input.strip_prefix('=') {
        return !body.is_empty();
    }
    if let Some(body) = input.strip_prefix(['+', '-']) {
        return !body.is_empty() && body.trim().parse::<f64>().is_err();
    }
    false
}

/// Text as an input that keeps it text.
fn value_text(v: &str) -> String {
    let looks_typed = v.starts_with(['=', '\'', '+', '-'])
        || v.chars().any(|c| c.is_ascii_digit())
        || v.eq_ignore_ascii_case("true")
        || v.eq_ignore_ascii_case("false");
    if looks_typed {
        format!("'{v}")
    } else {
        v.to_string()
    }
}

/// Characters a tab name may not hold (spec §4.1, the F4 tab strip).
pub const FORBIDDEN_TAB_CHARS: &[char] = &['[', ']', ':', '*', '?', '/', '\\'];
/// Letters a tab name may hold (spec §4.1).
pub const MAX_TAB_NAME: usize = 31;

/// The name a sheet tab goes by: trimmed and NFC-composed, as the doc rules read it. The model
/// names its IronCalc sheet with it, so decomposed letters count once there too.
pub fn canonical_tab_name(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.trim().nfc().collect()
}

/// [`canonical_tab_name`] in lower case: two tab names clash when these are equal.
pub fn fold_tab_name(name: &str) -> String {
    canonical_tab_name(name).to_lowercase()
}

pub(super) fn same_name(a: &str, b: &str) -> bool {
    fold_tab_name(a) == fold_tab_name(b)
}

/// Why a sheet-tab name breaks the rules (spec §4.1), worded as the F4 tab strip words it. The
/// doc validation and the model both read names through this, so they always agree.
pub fn tab_name_problem(name: &str) -> Option<String> {
    let name = canonical_tab_name(name);
    if name.is_empty() {
        return Some("Type a name for the tab.".into());
    }
    if name.chars().count() > MAX_TAB_NAME {
        return Some(format!(
            "A tab name can be at most {MAX_TAB_NAME} characters."
        ));
    }
    if name.contains(FORBIDDEN_TAB_CHARS) {
        return Some("A tab name can't contain any of these characters: [ ] : * ? / \\".into());
    }
    if name.starts_with("__") {
        return Some("A tab name can't start with two underscores (__).".into());
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Some("A tab name can't start or end with an apostrophe (').".into());
    }
    None
}

/// Whether a stored tab name can name its IronCalc sheet: the tab-name rules and no earlier
/// sheet with the same folded name.
pub(crate) fn model_name_ok(name: &str, taken: &[String]) -> bool {
    tab_name_problem(name).is_none() && !taken.iter().any(|t| same_name(t, name))
}

/// The model name of a tab whose stored name cannot be used: `_tab_<key>`, made free. Formulas
/// that name the stored name then see #REF!, and the workbook still opens.
fn internal_name(key: &str, taken: &[String]) -> String {
    let mut name = format!("_tab_{key}");
    while taken.iter().any(|t| same_name(t, &name)) {
        name.push('_');
    }
    name
}

fn place_sheet(model: &mut Model<'static>, i: usize, name: &str) -> Result<(), String> {
    if i == 0 {
        model.rename_sheet("Sheet1", name)
    } else {
        model.add_sheet(name)
    }
}

impl SheetModel {
    /// Build from the sheet tabs (key, name, grid) in doc order, then evaluate.
    pub fn build(tabs: Vec<(String, String, Grid)>) -> Result<Self, String> {
        Self::build_with(tabs, None)
    }

    /// [`Self::build`] with the data tabs a formula may read (answered as the viewer).
    pub fn build_with(
        tabs: Vec<(String, String, Grid)>,
        env: Option<LiftEnv>,
    ) -> Result<Self, String> {
        let mut me = Self::assemble(tabs, env)?;
        me.settle()?;
        Ok(me)
    }

    /// [`Self::build_with`] before the first evaluation: pivots placed now are there when the
    /// formulas (and the queries they lift) first read them. [`Self::settle`] must follow.
    pub fn assemble(
        tabs: Vec<(String, String, Grid)>,
        env: Option<LiftEnv>,
    ) -> Result<Self, String> {
        let mut model = Model::new_empty("egret", "en", "UTC", "en").map_err(ic)?;
        let mut out = Vec::with_capacity(tabs.len());
        let mut names: Vec<String> = Vec::with_capacity(tabs.len() + 1);
        for (i, (key, name, grid)) in tabs.into_iter().enumerate() {
            let mut chosen = if model_name_ok(&name, &names) {
                canonical_tab_name(&name)
            } else {
                internal_name(&key, &names)
            };
            if place_sheet(&mut model, i, &chosen).is_err() {
                // IronCalc refused a name the rules let through: fall back, never fail the open.
                chosen = internal_name(&key, &names);
                place_sheet(&mut model, i, &chosen).map_err(ic)?;
            }
            names.push(chosen);
            out.push(ModelTab {
                key,
                name,
                sheet: i as u32,
                grid,
            });
        }
        if out.is_empty() {
            model.rename_sheet("Sheet1", HIDDEN_SHEET).map_err(ic)?;
        } else {
            model.add_sheet(HIDDEN_SHEET).map_err(ic)?;
        }
        names.push(HIDDEN_SHEET.to_string());
        let hidden = out.len() as u32;
        model
            .set_sheet_state(hidden, SheetState::VeryHidden)
            .map_err(ic)?;
        let mut me = Self {
            model,
            tabs: out,
            names,
            notes: HashMap::new(),
            text_formats: HashMap::new(),
            values: HashMap::new(),
            overlays: BTreeMap::new(),
            unknown: UnknownCells::default(),
            unreported: BTreeSet::new(),
            lift: LiftState::new(env),
            quarantined: BTreeMap::new(),
            evaluations: 0,
            quarantine_end: 0,
            costs: HashMap::new(),
            too_costly: BTreeMap::new(),
            dirty: BTreeSet::new(),
            cond: CondMemo::default(),
            stale: true,
            sources: String::new(),
        };
        for formulas in [false, true] {
            for t in 0..me.tabs.len() {
                let sheet = me.tabs[t].sheet;
                let cells: Vec<((u32, u32), GridCell)> = me.tabs[t]
                    .grid
                    .cells
                    .iter()
                    .filter(|(_, v)| is_formula_input(&v.input) == formulas)
                    .map(|(k, v)| (*k, v.clone()))
                    .collect();
                for ((r, c), cell) in cells {
                    me.write_cell(sheet, r, c, Some(&cell))?;
                }
            }
        }
        Ok(me)
    }

    /// Full IronCalc evaluations run so far (tests pin the quarantine's cost with it).
    #[doc(hidden)]
    pub fn evaluations(&self) -> usize {
        self.evaluations
    }

    /// Evaluates when something changed since the last evaluation; the next [`Self::sync`]
    /// reports what moved, except after the first one, when there was nothing before.
    pub fn settle(&mut self) -> Result<(), String> {
        if !self.stale {
            return Ok(());
        }
        let first = self.evaluations == 0;
        self.evaluate_lifted()?;
        self.stale = false;
        let moved = self.recompute();
        if !first {
            self.unreported.extend(moved);
        }
        Ok(())
    }

    pub fn tabs(&self) -> &[ModelTab] {
        &self.tabs
    }

    /// Digest of the document's data sources this model was built from (a co-editing read
    /// refuses to advance a model whose tables changed).
    pub fn sources(&self) -> &str {
        &self.sources
    }

    /// Record which data sources the model's lifts were built from.
    pub fn set_sources(&mut self, sources: String) {
        self.sources = sources;
    }

    /// Move the model's grids to `next` (the stored content of a newer revision) in place
    /// without evaluating: cells whose input or style changed go into IronCalc, and when a
    /// formula or a number format changed the formulas are laid down again in build order so
    /// inherited formats match a new model. Answers `Err` when a sheet came, went, was renamed
    /// or was reordered: the caller builds a new model instead. [`Self::settle`] or
    /// [`Self::sync`] must follow.
    pub fn put_grids(&mut self, next: Vec<(String, String, Arc<Grid>)>) -> Result<(), String> {
        if next.len() != self.tabs.len() {
            return Err("sheet model: sheets were added or removed".into());
        }
        for ((key, name, _), tab) in next.iter().zip(&self.tabs) {
            if tab.key != *key || tab.name != *name {
                return Err("sheet model: sheets were renamed or reordered".into());
            }
        }
        let mut any = self.stale;
        let mut format_sync = false;
        type CellChange = (u32, u32, Option<GridCell>);
        let mut changed: Vec<(usize, Vec<CellChange>)> = Vec::new();
        for (i, (_, _, grid)) in next.into_iter().enumerate() {
            if self.tabs[i].grid == *grid {
                continue;
            }
            any = true;
            let changes: Vec<CellChange> = {
                let old = &self.tabs[i].grid;
                let mut touched = BTreeSet::new();
                for (k, cell) in &old.cells {
                    if grid.cells.get(k) != Some(cell) {
                        touched.insert(*k);
                    }
                }
                for k in grid.cells.keys() {
                    if !old.cells.contains_key(k) {
                        touched.insert(*k);
                    }
                }
                touched
                    .into_iter()
                    .map(|(r, c)| (r, c, grid.cells.get(&(r, c)).cloned()))
                    .collect()
            };
            let sheet = self.tabs[i].sheet;
            for (r, c, new) in &changes {
                let old = self.tabs[i].grid.cells.get(&(*r, *c));
                let old_formula = old.is_some_and(|x| is_formula_input(&x.input));
                let new_formula = new.as_ref().is_some_and(|x| is_formula_input(&x.input));
                // A pivot covers the cell's grid side: the formulas must be laid down again so
                // what they inherit from it is what a new model gives them.
                let under_pivot = self.overlays.get(&sheet).is_some_and(|o| o.covers(*r, *c));
                if old_formula || new_formula || under_pivot {
                    format_sync = true;
                }
            }
            let full = match Arc::try_unwrap(grid) {
                Ok(g) => g,
                Err(g) => (*g).clone(),
            };
            self.tabs[i].grid = full;
            changed.push((i, changes));
        }
        let mut covered: BTreeMap<u32, BTreeSet<(u32, u32)>> = BTreeMap::new();
        for (i, changes) in &changed {
            let sheet = self.tabs[*i].sheet;
            for (r, c, new) in changes {
                let new_formula = new.as_ref().is_some_and(|x| is_formula_input(&x.input));
                if new_formula {
                    continue;
                }
                let before = self.num_fmt_at(sheet, *r, *c)?;
                self.write_cell(sheet, *r, *c, new.as_ref())?;
                let after = self.num_fmt_at(sheet, *r, *c)?;
                if before != after {
                    format_sync = true;
                }
                if self.overlay_cell((sheet, *r, *c)).is_some() {
                    covered.entry(sheet).or_default().insert((*r, *c));
                }
            }
        }
        if format_sync {
            // A formula takes the number format of a cell it reads when it is written into
            // IronCalc. A new model has the grid's cells there while its formulas go in; here a
            // shown pivot stands over its cells, so put the grid's side back until the formulas
            // are laid down again, then restore the pivot in [`Self::restore_overlay_cells`].
            let mut under: Vec<(u32, (u32, u32), Option<GridCell>)> = Vec::new();
            for t in 0..self.tabs.len() {
                let sheet = self.tabs[t].sheet;
                let Some(o) = self.overlays.get(&sheet) else {
                    continue;
                };
                let mut cells: BTreeSet<(u32, u32)> = o.cells().keys().copied().collect();
                for (r, c) in self.tabs[t].grid.cells.keys() {
                    if o.covers(*r, *c) {
                        cells.insert((*r, *c));
                    }
                }
                for (r, c) in cells {
                    let cell = self.tabs[t].grid.cells.get(&(r, c)).cloned();
                    if cell.is_some() || self.num_fmt_at(sheet, r, c)? != "general" {
                        under.push((sheet, (r, c), cell));
                    }
                }
            }
            for (sheet, (r, c), cell) in under {
                self.write_cell(sheet, r, c, cell.as_ref())?;
                covered.entry(sheet).or_default().insert((r, c));
            }
            for t in 0..self.tabs.len() {
                let sheet = self.tabs[t].sheet;
                let formulas: Vec<((u32, u32), GridCell)> = self.tabs[t]
                    .grid
                    .cells
                    .iter()
                    .filter(|(_, v)| is_formula_input(&v.input))
                    .map(|(k, v)| (*k, v.clone()))
                    .collect();
                for ((r, c), _) in &formulas {
                    let (row, col) = (*r as i32 + 1, *c as i32 + 1);
                    self.model
                        .set_cell_style(sheet, row, col, &Style::default())
                        .map_err(ic)?;
                    if self.overlay_cell((sheet, *r, *c)).is_some() {
                        covered.entry(sheet).or_default().insert((*r, *c));
                    }
                }
            }
            for t in 0..self.tabs.len() {
                let sheet = self.tabs[t].sheet;
                let formulas: Vec<((u32, u32), GridCell)> = self.tabs[t]
                    .grid
                    .cells
                    .iter()
                    .filter(|(_, v)| is_formula_input(&v.input))
                    .map(|(k, v)| (*k, v.clone()))
                    .collect();
                for ((r, c), cell) in formulas {
                    self.write_cell(sheet, r, c, Some(&cell))?;
                }
            }
        }
        for (sheet, cells) in covered {
            let cells: Vec<(u32, u32)> = cells.into_iter().collect();
            self.restore_overlay_cells(sheet, &cells)?;
        }
        if any || format_sync {
            self.stale = true;
        }
        Ok(())
    }

    fn num_fmt_at(&self, sheet: u32, r: u32, c: u32) -> Result<String, String> {
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        self.model
            .get_style_for_cell(sheet, row, col)
            .map(|s| s.num_fmt)
            .map_err(ic)
    }

    /// Move the model to `next` (the stored content of a newer revision) in place: only cells
    /// whose input or style changed go into IronCalc, then one evaluation. Answers `Err` when a
    /// sheet came, went, was renamed or was reordered: the caller builds a new model instead.
    /// The result equals a build from `next`; lifted values keep their read time, so the cache
    /// TTL still expires the model [`crate::sheet::cache::DEFAULT_LIFT_TTL`] after they were read.
    pub fn advance(&mut self, next: Vec<(String, String, Arc<Grid>)>) -> Result<(), String> {
        self.put_grids(next)?;
        if self.stale {
            self.evaluate_lifted()?;
            self.stale = false;
            self.recompute();
        }
        Ok(())
    }

    pub fn tab(&self, key: &str) -> Option<&ModelTab> {
        self.tabs.iter().find(|t| t.key == key)
    }

    /// Every tab's grid by key, for [`crate::sheet::ops::apply`]. Ops change the grids only;
    /// [`Self::sync`] pushes the touched cells into IronCalc afterwards.
    pub fn grids_mut(&mut self) -> std::collections::BTreeMap<String, &mut Grid> {
        self.tabs
            .iter_mut()
            .map(|t| (t.key.clone(), &mut t.grid))
            .collect()
    }

    /// Filled cells across every sheet tab (the workbook cap counts these).
    pub fn filled(&self) -> u64 {
        self.tabs.iter().map(|t| u64::from(t.grid.filled())).sum()
    }

    /// Rough memory footprint for the cache byte cap.
    pub fn approx_bytes(&self) -> usize {
        let mut n = 64 * 1024;
        for t in &self.tabs {
            for cell in t.grid.cells.values() {
                n += 256 + cell.input.len() * 2;
            }
        }
        n + self.overlay_bytes()
    }

    /// Reads every cell's value again; the cells whose value or text is not what it was, the ones
    /// that are gone included.
    pub(super) fn recompute(&mut self) -> BTreeSet<(u32, u32, u32)> {
        let mut changed = BTreeSet::new();
        let mut fresh: HashMap<(u32, u32, u32), Computed> = HashMap::new();
        for k in self.all_cell_keys() {
            let v = self.compute(k.0, k.1, k.2);
            if self.values.get(&k) != Some(&v) {
                changed.insert(k);
            }
            fresh.insert(k, v);
        }
        changed.extend(self.values.keys().filter(|k| !fresh.contains_key(k)));
        self.values = fresh;
        changed
    }

    /// The cells of a sheet that show something, by row: the grid's, and in place of those under
    /// an overlay the overlay's.
    fn shown(
        &self,
        tab: &ModelTab,
        range: std::ops::RangeInclusive<(u32, u32)>,
    ) -> BTreeSet<(u32, u32)> {
        let grid = tab.grid.cells.range(range.clone()).map(|(k, _)| *k);
        let Some(o) = self.overlays.get(&tab.sheet) else {
            return grid.collect();
        };
        let mut out: BTreeSet<_> = grid.filter(|(r, c)| !o.covers(*r, *c)).collect();
        out.extend(o.cells().range(range).map(|(k, _)| *k));
        out
    }

    fn all_cell_keys(&self) -> Vec<(u32, u32, u32)> {
        let mut out = Vec::new();
        for t in &self.tabs {
            for (r, c) in self.shown(t, (0, 0)..=(u32::MAX, u32::MAX)) {
                out.push((t.sheet, r, c));
            }
        }
        out
    }

    /// Push one grid cell (or its absence) into IronCalc. Style first, then the input (IronCalc
    /// may pick a number format from what was typed, e.g. `10%`), then an explicit format.
    pub(super) fn write_cell(
        &mut self,
        sheet: u32,
        r: u32,
        c: u32,
        cell: Option<&GridCell>,
    ) -> Result<(), String> {
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        self.notes.remove(&(sheet, r, c));
        self.text_formats.remove(&(sheet, r, c));
        self.quarantined.remove(&(sheet, r, c));
        self.costs.remove(&(sheet, r, c));
        self.too_costly.remove(&(sheet, r, c));
        self.unknown.forget(&(sheet, r, c));
        self.dirty.insert((sheet, r, c));
        self.model
            .set_cell_style(sheet, row, col, &Style::default())
            .map_err(ic)?;
        self.unlift_cell((sheet, r, c));
        let input = cell.map(|x| x.input.as_str()).unwrap_or("");
        let draft = match (&self.lift.env, input.starts_with('=')) {
            (Some(env), true) => lift::draft(env, &self.names[sheet as usize], input),
            _ => None,
        };
        let ctx = whitelist::Context {
            sheets: &self.names,
            sheet,
            row: r,
            col: c,
        };
        let mut calls = Vec::new();
        let refused = match &draft {
            Some(d) => d.checks.iter().find_map(|t| {
                let (verdict, mut found) = whitelist::check_costed(t, &ctx);
                calls.append(&mut found);
                verdict.substitute()
            }),
            None => {
                let (verdict, found) = whitelist::check_costed(input, &ctx);
                calls = found;
                verdict.substitute()
            }
        };
        if refused.is_some() {
            calls.clear();
        }
        if refused.is_none() {
            let refs = whitelist::text_format_refs(input, &ctx);
            if !refs.is_empty() {
                self.text_formats.insert((sheet, r, c), refs);
            }
        }
        let fed = match (refused, draft) {
            (Some((sub, note)), _) => {
                self.notes.insert((sheet, r, c), note);
                sub.to_string()
            }
            (None, Some(d)) => {
                if let Some(n) = &d.note {
                    self.notes.insert((sheet, r, c), n.clone());
                }
                self.lift_register((sheet, r, c), &d)?
            }
            (None, None) => input.to_string(),
        };
        if !calls.is_empty() {
            self.costs.insert(
                (sheet, r, c),
                Costed {
                    calls,
                    fed: fed.clone(),
                },
            );
        }
        let model = &mut self.model;
        match whitelist::parse_guarded(|| model.set_user_input(sheet, row, col, fed)) {
            Ok(set) => set.map_err(ic)?,
            Err(()) => {
                // IronCalc panicked on this input: refuse it like an unreadable formula.
                let (sub, note) = whitelist::Verdict::Unreadable
                    .substitute()
                    .expect("Unreadable has a substitute");
                self.notes.insert((sheet, r, c), note);
                self.costs.remove(&(sheet, r, c));
                self.model
                    .set_user_input(sheet, row, col, sub.to_string())
                    .map_err(ic)?;
            }
        }
        if let Some(fmt) = cell.and_then(|x| x.style.num_fmt.as_ref()) {
            let mut style = self.model.get_style_for_cell(sheet, row, col).map_err(ic)?;
            style.num_fmt = fmt.clone();
            self.model
                .set_cell_style(sheet, row, col, &style)
                .map_err(ic)?;
        }
        Ok(())
    }

    /// Evaluate every formula; a panic inside IronCalc fails the request, never the thread.
    /// Formulas whose loops would pass the workbook budget are refused first (G6 T2).
    pub(super) fn evaluate(&mut self) -> Result<(), String> {
        // Cells set aside by an earlier evaluation get their real formula back first: their
        // inputs may be valid now.
        for (k, f) in std::mem::take(&mut self.quarantined) {
            self.notes.remove(&k);
            self.set_model_input(k, &f);
            self.dirty.insert(k);
        }
        self.guard_cost();
        if self.guarded_evaluate() {
            self.dirty.clear();
            return Ok(());
        }
        let start = self.evaluations;
        let out = self.quarantine_panicking_cells();
        self.dirty.clear();
        let (panics, first) = whitelist::take_caught_panics();
        let unproven = self
            .quarantined
            .keys()
            .filter(|k| self.notes.get(*k).map(String::as_str) == Some(NOT_CALCULATED))
            .count();
        tracing::warn!(
            panics,
            set_aside = self.quarantined.len(),
            unproven,
            extra_evaluations = self.evaluations - start,
            first = first.as_deref().unwrap_or("?"),
            failed = out.is_err(),
            "sheet model: IronCalc panicked during evaluation; panicking cells set aside"
        );
        out
    }

    /// Sum every fed formula's worst case over the workbook ([`cost::check_workbook_with`])
    /// and hold the refused ones as `#NUM!` in the IronCalc model, before anything runs.
    /// Formulas refused earlier that now fit get their input back. A single-cell argument is
    /// read from the pivot that covers it, else from the grid when it holds a typed number.
    fn guard_cost(&mut self) {
        let refused: BTreeMap<(u32, u32, u32), String> = {
            let resolve = |s, r, c| self.number_at((s, r, c));
            let items = self.costs.iter().map(|(k, c)| (*k, c.calls.as_slice()));
            match cost::check_workbook_with(items, resolve) {
                Ok(()) => BTreeMap::new(),
                Err(e) => e.refused.into_iter().collect(),
            }
        };
        let back: Vec<(u32, u32, u32)> = self
            .too_costly
            .keys()
            .filter(|k| !refused.contains_key(k))
            .copied()
            .collect();
        for k in back {
            let (fed, note) = self.too_costly.remove(&k).expect("listed");
            self.set_model_input(k, &fed);
            match note {
                Some(n) => self.notes.insert(k, n),
                None => self.notes.remove(&k),
            };
        }
        for (k, name) in refused {
            if self.too_costly.contains_key(&k) {
                continue;
            }
            let Some(fed) = self.costs.get(&k).map(|c| c.fed.clone()) else {
                continue;
            };
            let prior = self.notes.insert(k, cost::too_costly_sentence(&name));
            self.set_model_input(k, TOO_COSTLY_SUBSTITUTE);
            self.too_costly.insert(k, (fed, prior));
        }
    }

    /// IronCalc 0.9.1 panics (in debug builds) on some valid input, such as
    /// `=DATE(2020,99999999,1)`. Arguments can come from other cells, so they cannot all be
    /// pre-checked. After a panic, set aside the formulas written since the last evaluation that
    /// did not panic (all formulas when that is not enough), evaluate the rest, then bring them
    /// back by bisection (about k·log n evaluations for k bad ones of n, at most
    /// [`MAX_QUARANTINE_ROUNDS`] rounds deep, past which the whole group stays aside): one that
    /// panics on its own becomes `#NUM!` with a sentence, the others keep their values. The
    /// whole search spends at most [`QUARANTINE_BUDGET`] evaluations; formulas not yet tried
    /// when it runs out stay `#NUM!` with [`NOT_CALCULATED`], never a number. Only the
    /// IronCalc model holds the substitute; the grid keeps the user's input and the next
    /// evaluation retries the real formula.
    fn quarantine_panicking_cells(&mut self) -> Result<(), String> {
        let formulas = |me: &Self, keys: &mut dyn Iterator<Item = (u32, u32, u32)>| {
            let mut out = Vec::new();
            for (sheet, r, c) in keys {
                let formula = me
                    .model
                    .get_cell_formula(sheet, r as i32 + 1, c as i32 + 1)
                    .ok()
                    .flatten();
                if let Some(f) = formula {
                    let k = (sheet, r, c);
                    if me.too_costly.contains_key(&k) || me.unknown.holds(&k) {
                        continue;
                    }
                    out.push(((sheet, r, c), f));
                }
            }
            out
        };
        // The panicking evaluation that led here counts as the first of the budget.
        self.quarantine_end = self.evaluations - 1 + QUARANTINE_BUDGET;
        let changed = formulas(self, &mut self.dirty.clone().into_iter());
        let mut suspects = changed;
        let mut widened = false;
        loop {
            if suspects.is_empty() && widened {
                return Err(ic("evaluation failed".into()));
            }
            for (k, _) in &suspects {
                self.set_model_input(*k, QUARANTINE_SUBSTITUTE);
            }
            if !suspects.is_empty() && self.guarded_evaluate() {
                break;
            }
            if widened {
                return Err(ic("evaluation failed".into()));
            }
            // The changed formulas were not enough: an unchanged one panics on a changed value.
            for (k, f) in &suspects {
                self.set_model_input(*k, f);
            }
            suspects = formulas(self, &mut self.all_cell_keys().into_iter());
            widened = true;
        }
        let clean = self.restore(&suspects, false, 0);
        if !clean && !self.guarded_evaluate() {
            return Err(ic("evaluation failed".into()));
        }
        Ok(())
    }

    /// Set a formula aside: `#NUM!` in the model, the real one kept for the next evaluation.
    /// `proven` says it panicked on its own; otherwise the budget ran out before it was tried.
    fn set_aside(&mut self, k: (u32, u32, u32), f: &str, proven: bool) {
        self.set_model_input(k, QUARANTINE_SUBSTITUTE);
        self.quarantined.insert(k, f.to_string());
        let up = f.to_ascii_uppercase();
        let note = if !proven {
            NOT_CALCULATED
        } else if DATE_BUILDERS.iter().any(|s| up.contains(s)) {
            DATE_OUT_OF_RANGE
        } else {
            CALCULATION_FAILED
        };
        self.notes.insert(k, note.to_string());
    }

    /// The number a loop count in this cell holds, when it is known before anything runs: from the
    /// pivot that covers it, else a typed one; an empty cell counts as 0.
    fn number_at(&self, k: (u32, u32, u32)) -> Option<f64> {
        if let Some(n) = self.overlay_number(k) {
            return n;
        }
        let tab = self.tabs.get(k.0 as usize)?;
        match tab.grid.cells.get(&(k.1, k.2)) {
            None => Some(0.0),
            Some(cell) if cell.input.is_empty() => Some(0.0),
            Some(cell) => typed_number(&cell.input),
        }
    }

    /// Whether the workbook's formulas and the `more` ones together fit the budget of one
    /// evaluation ([`cost::MAX_LOOP_STEPS`]).
    pub(super) fn affords<'a>(
        &'a self,
        more: impl Iterator<Item = ((u32, u32, u32), &'a [cost::Call])>,
    ) -> bool {
        let own = self
            .costs
            .iter()
            .filter(|(k, _)| !self.too_costly.contains_key(k))
            .map(|(k, c)| (*k, c.calls.as_slice()));
        let resolve = |s, r, c| self.number_at((s, r, c));
        cost::check_workbook_with(own.chain(more), resolve).is_ok()
    }

    /// IronCalc's sheet names in model order, the hidden sheet last.
    pub(super) fn sheet_names(&self) -> &[String] {
        &self.names
    }

    /// Bring back a group of set-aside formulas, splitting it while it panics. `known_bad` says
    /// the group is already known to panic (its sibling restored cleanly), which saves an
    /// evaluation; `round` is the bisection depth. Returns whether the last evaluation ran on
    /// the model as it now stands.
    fn restore(
        &mut self,
        group: &[((u32, u32, u32), String)],
        known_bad: bool,
        round: u32,
    ) -> bool {
        if group.is_empty() {
            return false;
        }
        // One evaluation stays in reserve for the final one in `quarantine_panicking_cells`.
        if !known_bad && self.evaluations + 1 >= self.quarantine_end {
            for (k, f) in group {
                self.set_aside(*k, f, false);
            }
            return false;
        }
        if !known_bad {
            for (k, f) in group {
                self.set_model_input(*k, f);
            }
            if self.guarded_evaluate() {
                return true;
            }
            for (k, _) in group {
                self.set_model_input(*k, QUARANTINE_SUBSTITUTE);
            }
        }
        if group.len() == 1 || round >= MAX_QUARANTINE_ROUNDS {
            for (k, f) in group {
                self.set_aside(*k, f, true);
            }
            return false;
        }
        let (left, right) = group.split_at(group.len() / 2);
        let before = self.quarantined.len();
        self.restore(left, false, round + 1);
        let left_all_good = self.quarantined.len() == before;
        // The whole group panicked; if the left half came back whole, the right half panics.
        self.restore(right, left_all_good, round + 1)
    }

    /// Set one cell's input in the IronCalc model only (never the grid).
    pub(super) fn set_model_input(&mut self, (s, r, c): (u32, u32, u32), input: &str) {
        let _ = self
            .model
            .set_user_input(s, r as i32 + 1, c as i32 + 1, input.to_string());
    }

    /// One full IronCalc evaluation; `false` when it panicked.
    pub(super) fn guarded_evaluate(&mut self) -> bool {
        self.evaluations += 1;
        #[cfg(test)]
        let keys = test_panic::armed().then(|| self.all_cell_keys());
        let model = &mut self.model;
        whitelist::parse_guarded(|| {
            model.evaluate();
            #[cfg(test)]
            test_panic::check(model, keys.as_deref());
        })
        .is_ok()
    }

    /// The sentence for a TEXT call whose format comes from another cell's text and is a
    /// fraction format: IronCalc answers #VALUE! for it without a word. `error` is the cell's
    /// error text.
    fn text_fraction_note(&self, sheet: u32, r: u32, c: u32, error: &str) -> Option<String> {
        if error != "#VALUE!" {
            return None;
        }
        let targets = self.text_formats.get(&(sheet, r, c))?;
        for &(ts, tr, tc) in targets {
            let Ok(CellValue::String(format)) =
                self.model
                    .get_cell_value_by_index(ts, tr as i32 + 1, tc as i32 + 1)
            else {
                continue;
            };
            if whitelist::is_fraction_format(&format) {
                return Some(whitelist::TEXT_FRACTION_NOTE.to_string());
            }
        }
        None
    }

    fn compute(&self, sheet: u32, r: u32, c: u32) -> Computed {
        // Pivot output shows its own text: IronCalc has it as a double.
        if let Some(v) = self.overlay_cell((sheet, r, c)) {
            return v;
        }
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        let value = self
            .model
            .get_cell_value_by_index(sheet, row, col)
            .unwrap_or(CellValue::None);
        let kind = self.model.get_cell_type(sheet, row, col).ok();
        let v = match (value, kind) {
            (CellValue::String(s), Some(CellType::ErrorValue)) => Cell::E {
                v: s.clone(),
                m: self
                    .notes
                    .get(&(sheet, r, c))
                    .cloned()
                    .or_else(|| self.lift_note((sheet, r, c)))
                    .or_else(|| self.text_fraction_note(sheet, r, c, &s)),
            },
            (CellValue::None, _) => Cell::Null,
            (CellValue::String(s), _) => Cell::S { v: s },
            (CellValue::Number(n), _) => Cell::N { v: number_text(n) },
            (CellValue::Boolean(b), _) => Cell::B { v: b },
        };
        let plain = match &v {
            Cell::N { v } | Cell::S { v } | Cell::E { v, .. } => v.clone(),
            Cell::B { v } => if *v { "TRUE" } else { "FALSE" }.to_string(),
            _ => String::new(),
        };
        let f = match &v {
            Cell::Null => None,
            _ => self
                .model
                .get_formatted_cell_value(sheet, row, col)
                .ok()
                .filter(|f| *f != plain)
                // A number format IronCalc cannot read formats every value as `#VALUE!`:
                // show the plain value instead (G7a T6).
                .filter(|f| matches!(v, Cell::E { .. }) || f != "#VALUE!"),
        };
        (v, f)
    }

    fn sheet_cell(
        &self,
        tab: &ModelTab,
        ids: &HashMap<&StyleAttrs, u32>,
        r: u32,
        c: u32,
    ) -> SheetCell {
        if let Some((v, f)) = self.overlay_cell((tab.sheet, r, c)) {
            // What the grid holds under it (a style) is not shown.
            let look = self.overlay_look((tab.sheet, r, c));
            return SheetCell {
                tab: None,
                r,
                c,
                i: None,
                v,
                f,
                s: look.and_then(|l| ids.get(l).copied()).unwrap_or(0),
            };
        }
        let cell = tab.grid.cells.get(&(r, c));
        let (v, f) = match cell {
            Some(_) => self
                .values
                .get(&(tab.sheet, r, c))
                .cloned()
                .unwrap_or((Cell::Null, None)),
            None => (Cell::Null, None),
        };
        SheetCell {
            tab: None,
            r,
            c,
            i: cell
                .filter(|x| !x.input.is_empty())
                .map(|x| x.input.clone()),
            v,
            f,
            s: cell.and_then(|x| ids.get(&x.style).copied()).unwrap_or(0),
        }
    }

    /// Attributes → id. A file can bring thousands of styles, so cells never search the table.
    fn style_ids(table: &BTreeMap<u32, StyleAttrs>) -> HashMap<&StyleAttrs, u32> {
        table.iter().map(|(id, a)| (a, *id)).collect()
    }

    fn api_styles(table: &BTreeMap<u32, StyleAttrs>) -> Vec<CellStyle> {
        table.iter().map(|(id, a)| a.api(*id)).collect()
    }

    /// The tab as the viewer sees it: the first `max_cells` cells by row.
    pub fn snapshot(&self, key: &str, max_cells: usize) -> Option<SheetSnapshot> {
        let tab = self.tab(key)?;
        let table = self.styles_shown(tab);
        let ids = Self::style_ids(&table);
        let content = tab.grid.to_content();
        let shown = self.shown(tab, (0, 0)..=(u32::MAX, u32::MAX));
        let cells: Vec<SheetCell> = shown
            .iter()
            .take(max_cells)
            .map(|(r, c)| self.sheet_cell(tab, &ids, *r, *c))
            .collect();
        // A pivot can reach past the stored grid; that much of it is this viewer's own.
        let end = self.overlays.get(&tab.sheet).map_or((0, 0), |o| o.end());
        Some(SheetSnapshot {
            rows: content.rows.max(end.0),
            cols: content.cols.max(end.1),
            truncated: shown.len() > max_cells,
            cells,
            styles: Self::api_styles(&table),
            col_widths: content.col_widths,
            row_heights: content.row_heights,
            frozen: SheetFrozen {
                rows: content.frozen.rows,
                columns: content.frozen.columns,
            },
            merges: tab.grid.merges.clone(),
            extracts: tab.grid.extracts.iter().map(Into::into).collect(),
            cond_formats: tab.grid.cond_formats.clone(),
            banding: tab.grid.banding.clone(),
        })
    }

    /// Cells of `range` that hold an input or a style.
    pub fn read(&self, key: &str, range: CellRange) -> Option<Vec<SheetCell>> {
        let tab = self.tab(key)?;
        let table = self.styles_shown(tab);
        let ids = Self::style_ids(&table);
        Some(
            self.shown(tab, (range.r0, 0)..=(range.r1, u32::MAX))
                .into_iter()
                .filter(|(_, c)| *c >= range.c0 && *c <= range.c1)
                .map(|(r, c)| self.sheet_cell(tab, &ids, r, c))
                .collect(),
        )
    }

    /// Which of the data tabs `names` the numbers of tab `key` come from: named by its own
    /// formulas, or by formulas of other tabs they point at, however many steps away.
    pub fn data_tabs_read(&self, key: &str, names: &[&str]) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let Some(start) = self.tab(key) else {
            return found;
        };
        let wanted: BTreeMap<String, &str> = names
            .iter()
            .map(|n| (n.trim().to_lowercase(), *n))
            .collect();
        // Every formula of the opened tab is a start, so references that stay on it lead nowhere
        // new; on another tab they do.
        let formulas = |t: &ModelTab, range: CellRange| -> Vec<(u32, u32, u32)> {
            t.grid
                .cells
                .range((range.r0, 0)..=(range.r1, u32::MAX))
                .filter(|((_, c), x)| *c >= range.c0 && *c <= range.c1 && x.input.starts_with('='))
                .map(|((r, c), _)| (t.sheet, *r, *c))
                .collect()
        };
        let whole = CellRange {
            r0: 0,
            c0: 0,
            r1: u32::MAX,
            c1: u32::MAX,
        };
        let mut todo = formulas(start, whole);
        let mut met: BTreeSet<(u32, u32, u32)> = todo.iter().copied().collect();
        while let Some((sheet, r, c)) = todo.pop() {
            if found.len() == wanted.len() {
                break;
            }
            let tab = &self.tabs[sheet as usize];
            let input = &tab.grid.cells[&(r, c)].input;
            for name in super::lift::tables_named(input) {
                if let Some(n) = wanted.get(&name.trim().to_lowercase()) {
                    found.insert(n.to_string());
                }
            }
            if sheet == start.sheet && !input.contains('!') {
                continue;
            }
            for (name, range) in super::shift::refs(input) {
                let target = match &name {
                    None => sheet,
                    Some(n) => match self.names.iter().position(|x| same_name(x, n)) {
                        Some(i) => i as u32,
                        None => continue,
                    },
                };
                if target == start.sheet {
                    continue;
                }
                let Some(t) = self.tabs.get(target as usize) else {
                    continue;
                };
                for k in formulas(t, range) {
                    if met.insert(k) {
                        todo.push(k);
                    }
                }
            }
        }
        found
    }

    /// The computed value of a cell, the output of a pivot included.
    pub(super) fn value_at(&self, k: (u32, u32, u32)) -> Option<&Cell> {
        self.values.get(&k).map(|(v, _)| v)
    }

    /// The computed values of a sheet, in no order.
    pub(super) fn values_on(&self, sheet: u32) -> impl Iterator<Item = ((u32, u32), &Cell)> {
        let on = self.values.iter().filter(move |(k, _)| k.0 == sheet);
        on.map(|(k, (v, _))| ((k.1, k.2), v))
    }

    /// The computed value of a cell of `tab`, without its formatted text.
    pub fn value(&self, tab: &ModelTab, r: u32, c: u32) -> Option<&Cell> {
        self.values.get(&(tab.sheet, r, c)).map(|(v, _)| v)
    }

    /// Computed values of the formula cells of `range`, as inputs that paste the same value
    /// (`copy` with `mode: values`): text that would parse as something else gets a `'`. Cells of
    /// a pivot are values too: they have no input to copy.
    pub fn value_inputs(&self, key: &str, range: CellRange) -> BTreeMap<(u32, u32), String> {
        let Some(tab) = self.tab(key) else {
            return BTreeMap::new();
        };
        self.shown(tab, (range.r0, 0)..=(range.r1, u32::MAX))
            .into_iter()
            .filter(|(_, c)| *c >= range.c0 && *c <= range.c1)
            .filter_map(|k| {
                let pivot = self.overlay_cell((tab.sheet, k.0, k.1)).is_some();
                let formula = || {
                    tab.grid
                        .cells
                        .get(&k)
                        .is_some_and(|x| x.input.starts_with('='))
                };
                (pivot || formula()).then_some((k, pivot))
            })
            .map(|((r, c), pivot)| {
                let v = as_input(self.values.get(&(tab.sheet, r, c)).map(|x| &x.0), pivot);
                ((r, c), v)
            })
            .collect()
    }

    /// Push the `touched` cells (tab key → cells) from the grids into IronCalc, evaluate, and
    /// return every cell whose input, style, value or formatted text changed (tab key, cell),
    /// plus the style table of each tab that has a changed cell.
    #[allow(clippy::type_complexity)]
    pub fn sync(
        &mut self,
        touched: &BTreeMap<String, BTreeSet<(u32, u32)>>,
    ) -> Result<(Vec<(String, SheetCell)>, Vec<CellStyle>), String> {
        for (key, cells) in touched {
            let Some(t) = self.tabs.iter().position(|t| &t.key == key) else {
                continue;
            };
            let sheet = self.tabs[t].sheet;
            for (r, c) in cells {
                // Under a pivot the pivot stays, until the next `set_overlays` finds the cell.
                if self.overlay_cell((sheet, *r, *c)).is_some() {
                    continue;
                }
                let cell = self.tabs[t].grid.cells.get(&(*r, *c)).cloned();
                self.write_cell(sheet, *r, *c, cell.as_ref())?;
            }
        }
        self.evaluate_lifted()?;
        self.stale = false;
        let mut changed_keys = std::mem::take(&mut self.unreported);
        for (key, cells) in touched {
            if let Some(t) = self.tab(key) {
                for (r, c) in cells {
                    changed_keys.insert((t.sheet, *r, *c));
                }
            }
        }
        changed_keys.extend(self.recompute());
        let mut out = Vec::with_capacity(changed_keys.len());
        let mut styles: BTreeMap<u32, CellStyle> = BTreeMap::new();
        for t in &self.tabs {
            let mine: Vec<&(u32, u32, u32)> =
                changed_keys.iter().filter(|k| k.0 == t.sheet).collect();
            if mine.is_empty() {
                continue;
            }
            let table = self.styles_shown(t);
            let ids = Self::style_ids(&table);
            for s in Self::api_styles(&table) {
                styles.insert(s.id, s);
            }
            for k in mine {
                out.push((t.key.clone(), self.sheet_cell(t, &ids, k.1, k.2)));
            }
        }
        Ok((out, styles.into_values().collect()))
    }
}

/// A test-only panic that depends on the model like a real IronCalc one: armed with a number,
/// an evaluation panics whenever any grid cell computes to exactly that number. A cell set
/// aside as `#NUM!` stops it, so the quarantine can find it.
#[cfg(test)]
mod test_panic {
    use super::*;

    thread_local! {
        static VALUE: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn arm(v: Option<f64>) {
        VALUE.with(|c| c.set(v));
    }

    pub(super) fn armed() -> bool {
        VALUE.with(|c| c.get()).is_some()
    }

    pub(super) fn check(model: &Model, keys: Option<&[(u32, u32, u32)]>) {
        let (Some(x), Some(keys)) = (VALUE.with(|c| c.get()), keys) else {
            return;
        };
        for (s, r, c) in keys {
            let v = model.get_cell_value_by_index(*s, *r as i32 + 1, *c as i32 + 1);
            if matches!(v, Ok(CellValue::Number(n)) if n == x) {
                panic!("test-only panic");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number the test-only panic is armed with.
    const PANICS: f64 = 271828.5;

    #[test]
    fn a_test_only_panic_reaches_the_quarantine() {
        test_panic::arm(Some(PANICS));
        let m = SheetModel::build(vec![(
            "t1".into(),
            "Sheet1".into(),
            grid(&[(0, 0, "=271828.5"), (0, 1, "=2+3"), (0, 2, "=B1*2")]),
        )])
        .expect("the open does not fail");
        test_panic::arm(None);
        assert_eq!(
            value(&m, "t1", 0, 0),
            Cell::E {
                v: "#NUM!".into(),
                m: Some(CALCULATION_FAILED.into())
            }
        );
        assert_eq!(value(&m, "t1", 0, 1), Cell::N { v: "5".into() });
        assert_eq!(value(&m, "t1", 0, 2), Cell::N { v: "10".into() });
    }

    /// 1,500 panicking cells among 3,000 good formulas: one build and one edit each run at most
    /// [`QUARANTINE_BUDGET`] extra evaluations (QA measured 6,385 evaluations and 28 s for the
    /// build before). A cell not proven fine when the budget runs out is an error, never a
    /// number.
    #[test]
    fn many_panicking_cells_cost_a_fixed_budget_and_never_show_a_number() {
        let mut cells: Vec<(u32, u32, String)> = Vec::new();
        for r in 0..3000u32 {
            cells.push((r, 0, format!("{}", r * 3)));
            cells.push((r, 1, format!("=A{}*2+1", r + 1)));
        }
        for r in 0..1500u32 {
            cells.push((r * 2, 2, "=271828.5".into()));
            cells.push((r * 2, 3, format!("=C{}+1", r * 2 + 1)));
        }
        let refs: Vec<(u32, u32, &str)> =
            cells.iter().map(|(r, c, i)| (*r, *c, i.as_str())).collect();
        test_panic::arm(Some(PANICS));
        let mut m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&refs))])
            .expect("the open does not fail");
        let built = m.evaluations;
        assert!(
            built <= QUARANTINE_BUDGET + 1,
            "{built} evaluations for the build"
        );
        let check = |m: &SheetModel, a1: u32| {
            let mut unproven = 0;
            for r in 0..3000u32 {
                let a = if r == 0 { a1 } else { r * 3 };
                assert_eq!(
                    value(m, "t1", r, 0),
                    Cell::N { v: a.to_string() },
                    "A{}",
                    r + 1
                );
                match value(m, "t1", r, 1) {
                    Cell::N { v } => assert_eq!(v, (a * 2 + 1).to_string(), "B{}", r + 1),
                    Cell::E { m: Some(_), .. } => unproven += 1,
                    other => panic!("B{}: {other:?}", r + 1),
                }
                if r % 2 == 0 {
                    for c in [2, 3] {
                        assert!(matches!(value(m, "t1", r, c), Cell::E { .. }), "{r},{c}");
                    }
                }
            }
            unproven
        };
        let unproven = check(&m, 0);
        eprintln!("build: {built} evaluations, {unproven} good formulas left unproven");
        // One edit: the same budget.
        let g = m.grids_mut().remove("t1").unwrap();
        g.cells.get_mut(&(0, 0)).unwrap().input = "7".into();
        let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(0, 0)]))]);
        m.sync(&touched).expect("sync does not fail");
        let edit = m.evaluations - built;
        test_panic::arm(None);
        assert!(
            edit <= QUARANTINE_BUDGET + 1,
            "{edit} evaluations for the edit"
        );
        let unproven = check(&m, 7);
        eprintln!("edit: {edit} evaluations, {unproven} good formulas left unproven");
    }

    fn grid(cells: &[(u32, u32, &str)]) -> Grid {
        let mut g = Grid::default();
        for (r, c, input) in cells {
            g.cells.insert(
                (*r, *c),
                GridCell {
                    input: input.to_string(),
                    style: StyleAttrs::default(),
                },
            );
        }
        g
    }

    fn value(m: &SheetModel, key: &str, r: u32, c: u32) -> Cell {
        m.read(
            key,
            CellRange {
                r0: r,
                c0: c,
                r1: r,
                c1: c,
            },
        )
        .unwrap()
        .pop()
        .map(|x| x.v)
        .unwrap_or(Cell::Null)
    }

    #[test]
    fn data_tabs_are_found_through_other_tabs_and_only_where_the_numbers_come_from() {
        let m = SheetModel::build(vec![
            (
                "a".into(),
                "A".into(),
                grid(&[
                    (0, 0, "=SUM('My B'!A:A)"),
                    (0, 1, "=Gone!A1"),
                    (0, 2, "=B9"),
                ]),
            ),
            // `C!A1` leads to Orders; B's own column B reads Stock, which A does not point at.
            (
                "b".into(),
                "My B".into(),
                grid(&[(4, 0, "=C2"), (1, 2, "=C!A1"), (0, 1, "=SUM(Stock[Qty])")]),
            ),
            (
                "c".into(),
                "C".into(),
                grid(&[(0, 0, "=SUM(orders[Rev])+'My B'!A5"), (1, 0, "=A!A1")]),
            ),
            (
                "d".into(),
                "D".into(),
                grid(&[(0, 0, "Orders[Rev]"), (0, 1, "=\"C!A1\"")]),
            ),
        ])
        .unwrap();
        let read = |key: &str| -> Vec<String> {
            let found = m.data_tabs_read(key, &["Orders", "Stock"]);
            found.into_iter().collect()
        };
        assert_eq!(read("a"), ["Orders"]);
        assert_eq!(read("b"), ["Orders", "Stock"]);
        assert_eq!(read("c"), ["Orders"]);
        assert!(read("d").is_empty());
        assert!(read("nope").is_empty());
    }

    #[test]
    fn evaluates_across_sheet_tabs_by_name() {
        let m = SheetModel::build(vec![
            ("t1".into(), "Inputs".into(), grid(&[(1, 1, "21")])),
            (
                "t2".into(),
                "Summary".into(),
                grid(&[(2, 2, "=Inputs!B2*2")]),
            ),
        ])
        .unwrap();
        assert_eq!(value(&m, "t2", 2, 2), Cell::N { v: "42".into() });
    }

    #[test]
    fn refused_functions_show_name_error_with_the_sentence_and_propagate() {
        let m = SheetModel::build(vec![(
            "t1".into(),
            "S".into(),
            grid(&[
                (0, 0, "=WEBSERVICE(\"x\")"),
                (0, 1, "=INDIRECT(\"C1\")"),
                (0, 2, "5"),
                (0, 3, "=CELL(\"filename\")"),
                (0, 4, "=FILTER(A:A,B:B)"),
                (1, 0, "=A1+1"),
                (2, 0, "=__x!A1"),
            ]),
        )])
        .unwrap();
        for (c, name) in [
            (0, "WEBSERVICE"),
            (1, "INDIRECT"),
            (3, "CELL"),
            (4, "FILTER"),
        ] {
            assert_eq!(
                value(&m, "t1", 0, c),
                Cell::E {
                    v: "#NAME?".into(),
                    m: Some(format!("Egret does not support {name} yet"))
                }
            );
        }
        assert!(matches!(value(&m, "t1", 1, 0), Cell::E { v, .. } if v == "#NAME?"));
        assert!(matches!(value(&m, "t1", 2, 0), Cell::E { v, .. } if v == "#REF!"));
        // The typed text is what the cell shows as input.
        let cell = m
            .read(
                "t1",
                CellRange {
                    r0: 0,
                    c0: 1,
                    r1: 0,
                    c1: 1,
                },
            )
            .unwrap();
        assert_eq!(cell[0].i.as_deref(), Some("=INDIRECT(\"C1\")"));
    }

    #[test]
    fn number_formats_give_formatted_text() {
        let mut g = grid(&[(0, 0, "1234.5"), (0, 1, "abc"), (0, 2, "=1/0")]);
        g.cells.get_mut(&(0, 0)).unwrap().style.num_fmt = Some("#,##0.00".into());
        let m = SheetModel::build(vec![("t1".into(), "S".into(), g)]).unwrap();
        let cells = m
            .read(
                "t1",
                CellRange {
                    r0: 0,
                    c0: 0,
                    r1: 0,
                    c1: 2,
                },
            )
            .unwrap();
        assert_eq!(cells[0].v, Cell::N { v: "1234.5".into() });
        assert_eq!(cells[0].f.as_deref(), Some("1,234.50"));
        assert_ne!(cells[0].s, 0);
        assert_eq!(cells[1].f, None, "plain text needs no formatted copy");
        assert!(matches!(&cells[2].v, Cell::E { v, m: None } if v == "#DIV/0!"));
    }

    #[test]
    fn the_hidden_sheet_is_very_hidden_and_not_a_tab() {
        let m = SheetModel::build(vec![("t1".into(), "S".into(), Grid::default())]).unwrap();
        let props = m.model.get_worksheets_properties();
        let hidden = props.iter().find(|p| p.name == HIDDEN_SHEET).unwrap();
        assert_eq!(hidden.state, "veryHidden");
        assert_eq!(m.tabs().len(), 1);
    }

    #[test]
    fn snapshot_truncates_by_row_order() {
        let cells: Vec<(u32, u32, String)> = (0..10).map(|r| (r, 0, r.to_string())).collect();
        let refs: Vec<(u32, u32, &str)> =
            cells.iter().map(|(r, c, s)| (*r, *c, s.as_str())).collect();
        let m = SheetModel::build(vec![("t1".into(), "S".into(), grid(&refs))]).unwrap();
        let snap = m.snapshot("t1", 4).unwrap();
        assert!(snap.truncated);
        assert_eq!(
            snap.cells.iter().map(|c| c.r).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert!(!m.snapshot("t1", 10).unwrap().truncated);
    }

    #[test]
    fn stored_tab_names_ironcalc_cannot_take_build_under_internal_names() {
        let long = "n".repeat(40);
        let names = [
            "Data", "data", "__x", "a:b", "a[1]", "a*b", "", "  ", &long, "q?", "s/t", "b\\c",
        ];
        let tabs: Vec<(String, String, Grid)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let input = (i + 1).to_string();
                (
                    format!("t{i}"),
                    n.to_string(),
                    grid(&[(0, 0, input.as_str())]),
                )
            })
            .chain([(
                "f".to_string(),
                "F".to_string(),
                grid(&[(0, 0, "=Data!A1"), (0, 1, "=__x!A1")]),
            )])
            .collect();
        let m = SheetModel::build(tabs).expect("an old doc with such names still builds");
        for (i, name) in names.iter().enumerate() {
            assert_eq!(
                value(&m, &format!("t{i}"), 0, 0),
                Cell::N {
                    v: (i + 1).to_string()
                },
                "tab {name:?}"
            );
        }
        // The first of a case-insensitive pair keeps the name formulas use.
        assert_eq!(value(&m, "f", 0, 0), Cell::N { v: "1".into() });
        // A stored tab called `__x` never becomes, or shadows, the hidden sheet.
        assert!(matches!(value(&m, "f", 0, 1), Cell::E { v, .. } if v == "#REF!"));
        let props = m.model.get_worksheets_properties();
        assert_eq!(
            props.iter().filter(|p| p.state == "veryHidden").count(),
            1,
            "only the hidden sheet is very hidden"
        );
        assert_eq!(props.last().unwrap().name, HIDDEN_SHEET);
        // The tab keeps its stored name; only the model names it otherwise.
        assert_eq!(m.tab("t2").unwrap().name, "__x");
    }

    #[test]
    fn sync_reports_dependents_in_other_tabs() {
        let mut m = SheetModel::build(vec![
            ("t1".into(), "Inputs".into(), grid(&[(1, 1, "21")])),
            (
                "t2".into(),
                "Summary".into(),
                grid(&[(2, 2, "=Inputs!B2*2"), (0, 0, "x")]),
            ),
        ])
        .unwrap();
        m.grids_mut()
            .get_mut("t1")
            .unwrap()
            .cells
            .get_mut(&(1, 1))
            .unwrap()
            .input = "5".into();
        let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(1, 1)]))]);
        let (changed, _) = m.sync(&touched).unwrap();
        let keys: Vec<(String, u32, u32)> =
            changed.iter().map(|(k, c)| (k.clone(), c.r, c.c)).collect();
        assert_eq!(keys, vec![("t1".into(), 1, 1), ("t2".into(), 2, 2)]);
        assert_eq!(changed[1].1.v, Cell::N { v: "10".into() });
    }

    #[test]
    fn a_formula_that_panics_ironcalc_builds_as_a_refused_cell() {
        let mut m = SheetModel::build(vec![(
            "t1".into(),
            "Sheet1".into(),
            grid(&[
                (0, 0, "=Sheet1!INDIRECT(\"A1\")"),
                (0, 1, "=A1"),
                (0, 2, "7"),
            ]),
        )])
        .expect("the open does not fail");
        let refused = Cell::E {
            v: "#ERROR!".into(),
            m: Some("This formula could not be read".into()),
        };
        assert_eq!(value(&m, "t1", 0, 0), refused);
        assert!(matches!(value(&m, "t1", 0, 1), Cell::E { .. }));
        // An edit with the same input later on is refused the same way, and the model still works.
        let g = m.grids_mut().remove("t1").unwrap();
        g.cells.get_mut(&(0, 2)).unwrap().input = "='Sheet1'!$INDIRECT(1)".into();
        let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(0, 2)]))]);
        m.sync(&touched).expect("sync does not fail");
        assert_eq!(value(&m, "t1", 0, 2), refused);
        let g = m.grids_mut().remove("t1").unwrap();
        g.cells.get_mut(&(0, 2)).unwrap().input = "8".into();
        m.sync(&touched).unwrap();
        assert_eq!(value(&m, "t1", 0, 2), Cell::N { v: "8".into() });
    }

    #[test]
    fn a_saved_cell_that_panics_evaluation_is_a_num_error_and_the_rest_still_computes() {
        let mut m = SheetModel::build(vec![(
            "t1".into(),
            "Sheet1".into(),
            grid(&[
                (0, 0, "=DATE(2020,99999999,1)"),
                (0, 1, "=EDATE(1,99999999)"),
                (0, 2, "=2+3"),
                (0, 3, "=C1*2"),
                (0, 4, "=A1+1"),
                (1, 0, "=DATE(2020,A3,1)"),
                (2, 0, "99999999"),
            ]),
        )])
        .expect("the open does not fail");
        let num = |m: &SheetModel, r, c| match value(m, "t1", r, c) {
            Cell::E { v, m } => (v, m),
            other => panic!("{other:?}"),
        };
        for (r, c) in [(0, 0), (0, 1), (1, 0)] {
            assert_eq!(
                num(&m, r, c),
                ("#NUM!".to_string(), Some(DATE_OUT_OF_RANGE.to_string())),
                "{r},{c}"
            );
        }
        assert_eq!(DATE_OUT_OF_RANGE, "A date in this formula is out of range");
        assert_eq!(value(&m, "t1", 0, 2), Cell::N { v: "5".into() });
        assert_eq!(value(&m, "t1", 0, 3), Cell::N { v: "10".into() });
        // An edit that fixes the cell brings it back.
        let g = m.grids_mut().remove("t1").unwrap();
        g.cells.get_mut(&(0, 0)).unwrap().input = "=DATE(2020,1,1)".into();
        let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(0, 0)]))]);
        m.sync(&touched).expect("sync does not fail");
        assert!(matches!(value(&m, "t1", 0, 0), Cell::N { .. }));
    }

    #[test]
    fn the_model_takes_every_name_the_doc_rules_accept_and_folds_them_the_same_way() {
        let decomposed: String = "ệ"
            .repeat(31)
            .chars()
            .flat_map(|c| match c {
                'ệ' => vec!['e', '\u{323}', '\u{302}'],
                x => vec![x],
            })
            .collect();
        let composed = "ệ".repeat(31);
        let m = SheetModel::build(vec![
            ("a".into(), decomposed.clone(), grid(&[(0, 0, "1")])),
            ("b".into(), "  Data ".into(), grid(&[(0, 0, "2")])),
            ("c".into(), "Cafe\u{301}".into(), grid(&[(0, 0, "3")])),
            (
                "f".into(),
                "F".into(),
                grid(&[
                    (0, 0, &format!("={composed}!A1")),
                    (0, 1, "=Data!A1"),
                    (0, 2, "='Café'!A1"),
                ]),
            ),
        ])
        .unwrap();
        // Decomposed letters count once, surrounding spaces are not part of the name.
        assert_eq!(value(&m, "f", 0, 0), Cell::N { v: "1".into() });
        assert_eq!(value(&m, "f", 0, 1), Cell::N { v: "2".into() });
        assert_eq!(value(&m, "f", 0, 2), Cell::N { v: "3".into() });
        // Names that differ only in spacing or composition clash: the first one keeps it.
        let m = SheetModel::build(vec![
            ("a".into(), "Café".into(), grid(&[(0, 0, "1")])),
            ("b".into(), "cafe\u{301} ".into(), grid(&[(0, 0, "2")])),
            ("f".into(), "F".into(), grid(&[(0, 0, "='Café'!A1")])),
        ])
        .unwrap();
        assert_eq!(value(&m, "f", 0, 0), Cell::N { v: "1".into() });
        assert!(m.names[1].starts_with("_tab_b"), "{:?}", m.names);
        let taken = ["Café".to_string()];
        assert!(!model_name_ok("cafe\u{301} ", &taken), "folded names clash");
        assert!(!model_name_ok(" CAFÉ", &taken), "folded names clash");
        assert!(model_name_ok("Cafe", &taken));
        // Each rule refuses the same names on both sides.
        for name in ["", "   ", "__x", " __x", "a:b", "'x", "x'", &"n".repeat(32)] {
            assert!(tab_name_problem(name).is_some(), "{name:?}");
            assert!(!model_name_ok(name, &[]), "{name:?}");
        }
        for name in ["Data", " Data ", decomposed.as_str(), "_x", "it's"] {
            assert_eq!(tab_name_problem(name), None, "{name:?}");
            assert!(model_name_ok(name, &[]), "{name:?}");
        }
    }

    fn date_grid(valid: usize, bad_rows: &[u32]) -> Grid {
        let mut cells: Vec<(u32, u32, String)> = (0..valid as u32)
            .map(|r| (r, 0, format!("=DATE(2020,{},1)", r % 12 + 1)))
            .collect();
        for r in bad_rows {
            cells.push((*r, 1, "=DATE(2020,99999999,1)".to_string()));
        }
        let refs: Vec<(u32, u32, &str)> =
            cells.iter().map(|(r, c, i)| (*r, *c, i.as_str())).collect();
        grid(&refs)
    }

    /// Bisection, not one evaluation per suspect: n valid date formulas plus k bad ones cost
    /// about k·log n evaluations.
    #[test]
    fn a_bad_date_among_many_good_ones_costs_a_logarithmic_number_of_evaluations() {
        let n = 5000usize;
        let start = std::time::Instant::now();
        let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), date_grid(n, &[2500]))])
            .expect("the open does not fail");
        let took = start.elapsed();
        let log_n = (usize::BITS - n.leading_zeros()) as usize;
        eprintln!("n={n}+1 bad: {} evaluations, {took:?}", m.evaluations);
        assert!(
            m.evaluations <= 2 * log_n + 8,
            "{} evaluations for n={n} (log n = {log_n})",
            m.evaluations
        );
        assert!(matches!(value(&m, "t1", 2500, 1), Cell::E { .. }));
        assert!(matches!(value(&m, "t1", 4999, 0), Cell::N { .. }));
        // Several bad ones, scattered: each is found and only those are set aside.
        let bad = [0u32, 1, 777, 4999];
        let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), date_grid(n, &bad))])
            .expect("the open does not fail");
        eprintln!("n={n}+{} bad: {} evaluations", bad.len(), m.evaluations);
        assert!(
            m.evaluations <= 2 * bad.len() * log_n + 8,
            "{}",
            m.evaluations
        );
        for r in 0..n as u32 {
            assert!(matches!(value(&m, "t1", r, 0), Cell::N { .. }), "row {r}");
            if bad.contains(&r) {
                assert!(matches!(value(&m, "t1", r, 1), Cell::E { .. }), "row {r}");
            }
        }
    }

    #[test]
    fn a_quarantined_cell_recovers_when_its_inputs_change_and_keeps_the_users_input() {
        let mut m = SheetModel::build(vec![(
            "t1".into(),
            "Sheet1".into(),
            grid(&[
                (0, 0, "=DATE(2020,A3,1)"),
                (0, 1, "=A1+1"),
                (2, 0, "99999999"),
            ]),
        )])
        .expect("the open does not fail");
        let note = Some(DATE_OUT_OF_RANGE.to_string());
        assert_eq!(
            value(&m, "t1", 0, 0),
            Cell::E {
                v: "#NUM!".into(),
                m: note.clone()
            }
        );
        let a1 = |m: &SheetModel| {
            m.read(
                "t1",
                CellRange {
                    r0: 0,
                    c0: 0,
                    r1: 0,
                    c1: 0,
                },
            )
            .unwrap()
            .pop()
            .unwrap()
            .i
        };
        assert_eq!(a1(&m).as_deref(), Some("=DATE(2020,A3,1)"));
        // Fix only the input cell: A1 and its dependent B1 compute again.
        let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(2, 0)]))]);
        m.grids_mut()
            .remove("t1")
            .unwrap()
            .cells
            .get_mut(&(2, 0))
            .unwrap()
            .input = "5".into();
        let (changed, _) = m.sync(&touched).expect("sync does not fail");
        // 2020-05-01 is serial 43952.
        assert_eq!(value(&m, "t1", 0, 0), Cell::N { v: "43952".into() });
        assert_eq!(value(&m, "t1", 0, 1), Cell::N { v: "43953".into() });
        assert!(
            changed.iter().any(|(_, c)| (c.r, c.c) == (0, 1)),
            "B1 reported as changed"
        );
        assert_eq!(a1(&m).as_deref(), Some("=DATE(2020,A3,1)"));
        // Break it again: back to the sentence.
        m.grids_mut()
            .remove("t1")
            .unwrap()
            .cells
            .get_mut(&(2, 0))
            .unwrap()
            .input = "99999999".into();
        m.sync(&touched).expect("sync does not fail");
        assert_eq!(
            value(&m, "t1", 0, 0),
            Cell::E {
                v: "#NUM!".into(),
                m: note
            }
        );
        assert_eq!(a1(&m).as_deref(), Some("=DATE(2020,A3,1)"));
    }
}
