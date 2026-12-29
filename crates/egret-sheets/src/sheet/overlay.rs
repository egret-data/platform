//! Pivot output shown as cells of the viewer's model (G4 T4).
//!
//! The cells never enter a [`Grid`](crate::sheet::content::Grid): content, its hash, the filled
//! count and the extent come from the grids alone, so nothing one viewer sees can be stored.
//! IronCalc gets the values as literals, so formulas read them; what the grid shows is the
//! layout's own text, which keeps digits a double does not.
//!
//! Every change goes through [`SheetModel::evaluate_lifted`], the one way to IronCalc. The cost
//! guard (G6 T2, `guard_cost` in `model.rs`) runs there, before anything is evaluated, so a
//! formula over 200,000 pivot cells is counted like one over typed cells, and a loop count held by
//! a pivot cell ([`SheetModel::overlay_number`]) like a typed one.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use ironcalc_base::types::Style;

use crate::dto::{Anchor, Cell, CellRange, PivotPart, PivotPartStyle};
use crate::sheet::content::{Grid, GridCell, StyleAttrs, MAX_COLS, MAX_ROWS};
use crate::sheet::model::{Computed, ModelTab, SheetModel};
use crate::sheet::ops::apply_patch;
use crate::sheet::pivot_ops::PivotCell;
use crate::viz::layout::{PartAt, PivotLayout};

/// Cells every overlay of a model may cover together, blanks inside a pivot included.
pub const MAX_OVERLAY_CELLS: u64 = 200_000;

/// Shown at the anchor of a pivot that does not fit where it is.
pub const SPILL: &str = "#SPILL!";
/// Shown at the anchor of a pivot that has no output (yet).
pub const NOT_AVAILABLE: &str = "#N/A";

/// One pivot of a sheet as this viewer sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub object: String,
    pub anchor: Anchor,
    pub outcome: OverlayOutcome,
    /// When the engine answered; the model is not served [`DEFAULT_LIFT_TTL`] after the oldest.
    ///
    /// [`DEFAULT_LIFT_TTL`]: crate::sheet::cache::DEFAULT_LIFT_TTL
    pub computed_at: Instant,
    /// The looks of its parts.
    pub styles: Vec<PivotPartStyle>,
}

/// How a share of a total is shown unless a style says otherwise, as in Explore.
const SHARE_FORMAT: &str = "0.0%";

/// The look of a part: the styles for all of it, then those for its metric. A total shows its
/// metric in the number format of the metric's values, unless it has one of its own.
fn look_of(styles: &[PivotPartStyle], at: PartAt<'_>) -> StyleAttrs {
    let mut out = StyleAttrs::default();
    if at.share {
        out.num_fmt = Some(SHARE_FORMAT.into());
    }
    let is_total = matches!(at.part, PivotPart::Subtotal | PivotPart::GrandTotal);
    if is_total && at.metric.is_some() {
        let part = PivotPart::Values;
        out.num_fmt = look_of(styles, PartAt { part, ..at }).num_fmt;
    }
    let mine = |s: &&PivotPartStyle| s.part == at.part;
    for s in styles.iter().filter(mine).filter(|s| s.metric.is_none()) {
        apply_patch(&mut out, &s.style);
    }
    let metric = |s: &&PivotPartStyle| s.metric.is_some() && s.metric.as_deref() == at.metric;
    for s in styles.iter().filter(mine).filter(metric) {
        apply_patch(&mut out, &s.style);
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum OverlayOutcome {
    Placed(PivotLayout),
    /// [`SPILL`] or [`NOT_AVAILABLE`], at the anchor alone.
    Error(&'static str),
}

impl Overlay {
    /// Rows and columns it covers.
    fn size(&self) -> (u32, u32) {
        match &self.outcome {
            OverlayOutcome::Placed(l) => (l.rows, l.cols),
            OverlayOutcome::Error(_) => (1, 1),
        }
    }

    /// (`r`, `c`) from the anchor when the overlay covers that cell.
    fn relative(&self, r: u32, c: u32) -> Option<(u32, u32)> {
        let (r, c) = (r.checked_sub(self.anchor.r)?, c.checked_sub(self.anchor.c)?);
        let (rows, cols) = self.size();
        (r < rows && c < cols).then_some((r, c))
    }
}

/// The overlays of one sheet and where their filled cells are.
#[derive(Debug, Default)]
pub(super) struct SheetOverlays {
    list: Vec<Overlay>,
    cells: BTreeMap<(u32, u32), Computed>,
    /// The look of every cell that has one: a place in `styles`.
    looks: BTreeMap<(u32, u32), usize>,
    styles: Vec<StyleAttrs>,
}

impl SheetOverlays {
    pub(super) fn covers(&self, r: u32, c: u32) -> bool {
        self.list.iter().any(|o| o.relative(r, c).is_some())
    }

    pub(super) fn cells(&self) -> &BTreeMap<(u32, u32), Computed> {
        &self.cells
    }

    /// The rows and columns of each pivot that is shown.
    pub(super) fn placed(
        &self,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, std::ops::Range<u32>)> + '_ {
        let shown = |o: &&Overlay| matches!(o.outcome, OverlayOutcome::Placed(_));
        self.list.iter().filter(shown).map(|o| {
            let (rows, cols) = o.size();
            (o.anchor.r..o.anchor.r + rows, o.anchor.c..o.anchor.c + cols)
        })
    }

    /// The pivots whose values are shown: object id and cells.
    pub(super) fn placed_by(&self) -> impl Iterator<Item = (&str, CellRange)> + '_ {
        let shown = |o: &&Overlay| matches!(o.outcome, OverlayOutcome::Placed(_));
        self.list.iter().filter(shown).map(|o| {
            let (rows, cols) = o.size();
            let range = CellRange {
                r0: o.anchor.r,
                c0: o.anchor.c,
                r1: o.anchor.r + rows - 1,
                c1: o.anchor.c + cols - 1,
            };
            (o.object.as_str(), range)
        })
    }

    pub(super) fn shown(&self) -> &[Overlay] {
        &self.list
    }

    /// The row and column after the last covered cell.
    pub(super) fn end(&self) -> (u32, u32) {
        self.list.iter().fold((0, 0), |(r, c), o| {
            let (rows, cols) = o.size();
            (r.max(o.anchor.r + rows), c.max(o.anchor.c + cols))
        })
    }

    fn look(&self, r: u32, c: u32) -> Option<&StyleAttrs> {
        self.looks.get(&(r, c)).map(|i| &self.styles[*i])
    }

    fn index(list: Vec<Overlay>) -> Self {
        let mut cells = BTreeMap::new();
        let (mut looks, mut styles) = (BTreeMap::new(), Vec::new());
        for (i, o) in list.iter().enumerate() {
            match &o.outcome {
                OverlayOutcome::Placed(l) => {
                    for x in l.cells.iter().filter(|x| x.v != Cell::Null) {
                        cells.insert(
                            (o.anchor.r + x.r, o.anchor.c + x.c),
                            (x.v.clone(), x.f.clone()),
                        );
                    }
                    let mut known: BTreeMap<PartAt<'_>, Option<usize>> = BTreeMap::new();
                    for (r, c) in (0..l.rows).flat_map(|r| (0..l.cols).map(move |c| (r, c))) {
                        let part = l.part_at(r, c);
                        let look = *known.entry(part).or_insert_with(|| {
                            let look = look_of(&o.styles, part);
                            (!look.is_default()).then(|| {
                                styles.push(look);
                                styles.len() - 1
                            })
                        });
                        if let Some(i) = look {
                            let at = (o.anchor.r + r, o.anchor.c + c);
                            looks.insert(at, i);
                            // A blank with a look is a cell to show.
                            cells.entry(at).or_insert((Cell::Null, None));
                        }
                    }
                }
                // An anchor inside an earlier pivot: that pivot keeps its cell.
                OverlayOutcome::Error(_)
                    if list[..i]
                        .iter()
                        .any(|x| x.relative(o.anchor.r, o.anchor.c).is_some()) => {}
                OverlayOutcome::Error(code) => {
                    let v = Cell::E {
                        v: code.to_string(),
                        m: None,
                    };
                    cells.insert((o.anchor.r, o.anchor.c), (v, None));
                }
            }
        }
        Self {
            list,
            cells,
            looks,
            styles,
        }
    }
}

/// The serial of `YYYY-MM-DD` when spreadsheets have one (from 1900 on).
pub(crate) fn date_serial(v: &str) -> Option<f64> {
    let d = chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()?;
    let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let days = d.signed_duration_since(epoch).num_days();
    (1..=2_958_465).contains(&days).then_some(days as f64)
}

impl SheetModel {
    /// Shows `overlays` on sheet `tab` in place of the ones it had, and evaluates. The list as it
    /// stands afterwards is [`Self::overlays`]: one whose anchor holds a typed cell is left out, a
    /// pivot that would cover a typed cell, another
    /// pivot before it or the sheet's edge becomes [`SPILL`], and one past
    /// [`MAX_OVERLAY_CELLS`] becomes [`NOT_AVAILABLE`]. The next [`Self::sync`] reports every
    /// cell this changed.
    pub fn set_overlays(&mut self, tab: &str, overlays: Vec<Overlay>) -> Result<(), String> {
        self.set_overlays_on(vec![(tab.to_string(), overlays)])
    }

    /// [`Self::set_overlays`] of several sheets with one evaluation.
    pub fn set_overlays_on(&mut self, sheets: Vec<(String, Vec<Overlay>)>) -> Result<(), String> {
        self.put_overlays_on(sheets)?;
        self.settle()
    }

    /// [`Self::set_overlays_on`] without the evaluation, for a [`Self::settle`] or [`Self::sync`]
    /// that follows.
    pub fn put_overlays_on(&mut self, sheets: Vec<(String, Vec<Overlay>)>) -> Result<(), String> {
        let mut left = Vec::with_capacity(sheets.len());
        for (tab, overlays) in sheets {
            let Some(sheet) = self.tab(&tab).map(|t| t.sheet) else {
                return Err(format!("no sheet {tab} to show a pivot on"));
            };
            left.push((sheet, overlays));
        }
        left.reverse();
        while let Some((sheet, overlays)) = left.pop() {
            // What the sheets still to come show now is about to go: it takes no room.
            let going: BTreeSet<u32> = left.iter().map(|(s, _)| *s).collect();
            self.stale |= self.replace_overlays(sheet, overlays, &going)?;
        }
        Ok(())
    }

    /// After cells under shown pivots were written or formatted again, put each covered
    /// touched cell's pivot output back into IronCalc (with its look's number format).
    pub(super) fn restore_overlay_cells(
        &mut self,
        sheet: u32,
        cells: &[(u32, u32)],
    ) -> Result<(), String> {
        let Some(o) = self.overlays.get(&sheet) else {
            return Ok(());
        };
        let mut mine: Vec<(u32, u32, Option<Computed>, Option<String>)> = Vec::new();
        for &(r, c) in cells {
            if !o.covers(r, c) {
                continue;
            }
            let cell = o.cells.get(&(r, c)).cloned();
            let format = o.look(r, c).and_then(|s| s.num_fmt.clone());
            mine.push((r, c, cell, format));
        }
        for (r, c, cell, format) in mine {
            self.write_cell(sheet, r, c, None)?;
            if let Some((v, _)) = cell {
                self.write_literal(sheet, r, c, &v)?;
                if let Some(format) = format {
                    let _ = self.formatted(sheet, r, c, &v, &format)?;
                }
            }
        }
        Ok(())
    }

    /// The overlays of `tab` as they are shown.
    pub fn overlays(&self, tab: &str) -> &[Overlay] {
        self.tab(tab)
            .and_then(|t| self.overlays.get(&t.sheet))
            .map_or(&[], |o| o.list.as_slice())
    }

    /// The overlay that covers cell (`r`, `c`) of `tab`, a blank inside it included, and the cell
    /// relative to its anchor.
    pub fn overlay_at(&self, tab: &str, r: u32, c: u32) -> Option<(&Overlay, u32, u32)> {
        self.overlays(tab)
            .iter()
            .find_map(|o| o.relative(r, c).map(|(r, c)| (o, r, c)))
    }

    /// What an overlay shows in a cell: `None` when none covers it.
    pub(super) fn overlay_cell(&self, (sheet, r, c): (u32, u32, u32)) -> Option<Computed> {
        let o = self.overlays.get(&sheet)?;
        match o.cells.get(&(r, c)) {
            Some(v) => Some(v.clone()),
            None => o.covers(r, c).then_some((Cell::Null, None)),
        }
    }

    /// The number a formula reads from a covered cell: `None` for text that is not one. Outer
    /// `None`: no overlay covers the cell.
    pub(super) fn overlay_number(&self, k: (u32, u32, u32)) -> Option<Option<f64>> {
        Some(match self.overlay_cell(k)?.0 {
            // An error ends the function that reads it before anything loops.
            Cell::Null | Cell::E { .. } => Some(0.0),
            Cell::B { v } => Some(f64::from(u8::from(v))),
            Cell::D { v } => date_serial(&v),
            Cell::N { v } | Cell::S { v } | Cell::Ts { v } => v.trim().parse().ok(),
        })
    }

    /// The styles of `tab` by id: the grid's, and those its pivots show.
    pub(super) fn styles_shown(&self, tab: &ModelTab) -> BTreeMap<u32, StyleAttrs> {
        let mut table = tab.grid.style_table();
        if let Some(o) = self.overlays.get(&tab.sheet) {
            Grid::add_styles(&mut table, o.styles.iter());
        }
        table
    }

    /// The grid of `tab` as it looks: what a pivot covers has the pivot's looks and no input. Its
    /// values are those of [`Self::value`]. For reading only, never to be stored.
    pub fn grid_shown<'a>(&self, tab: &'a ModelTab) -> Cow<'a, Grid> {
        let Some(o) = self.overlays.get(&tab.sheet).filter(|o| !o.list.is_empty()) else {
            return Cow::Borrowed(&tab.grid);
        };
        let mut grid = tab.grid.clone();
        grid.cells.retain(|(r, c), _| !o.covers(*r, *c));
        for (r, c) in o.cells.keys() {
            let style = o.look(*r, *c).cloned().unwrap_or_default();
            let input = String::new();
            grid.cells.insert((*r, *c), GridCell { input, style });
        }
        Cow::Owned(grid)
    }

    /// The look of a cell an overlay covers.
    pub(super) fn overlay_look(&self, (sheet, r, c): (u32, u32, u32)) -> Option<&StyleAttrs> {
        self.overlays.get(&sheet)?.look(r, c)
    }

    /// The cells of `range` that a pivot shows, blanks included, as inputs that paste the same: by
    /// object id, then from the pivot's anchor.
    pub fn pivot_cells(
        &self,
        tab: &str,
        range: CellRange,
    ) -> BTreeMap<String, BTreeMap<(u32, u32), PivotCell>> {
        let mut out: BTreeMap<String, BTreeMap<_, _>> = BTreeMap::new();
        let Some(sheet) = self.tab(tab).map(|t| t.sheet) else {
            return out;
        };
        for o in self.overlays(tab) {
            let (rows, cols) = o.size();
            let data = matches!(o.outcome, OverlayOutcome::Placed(_)).then(|| o.object.clone());
            for r in range.r0.max(o.anchor.r)..(o.anchor.r + rows).min(range.r1 + 1) {
                for c in range.c0.max(o.anchor.c)..(o.anchor.c + cols).min(range.c1 + 1) {
                    let value = self.overlay_cell((sheet, r, c)).map(|x| x.0);
                    let cell = PivotCell {
                        input: super::model::as_input(value.as_ref(), true),
                        data_of: data.clone(),
                    };
                    let of = out.entry(o.object.clone()).or_default();
                    of.insert((r - o.anchor.r, c - o.anchor.c), cell);
                }
            }
        }
        out
    }

    /// When the oldest pivot output shown was read.
    pub(super) fn overlaid_since(&self) -> Option<Instant> {
        let all = self.overlays.values().flat_map(|o| &o.list);
        all.map(|o| o.computed_at).min()
    }

    /// Rough memory of the overlays, for the cache byte cap.
    pub(super) fn overlay_bytes(&self) -> usize {
        let text = |v: &Cell| match v {
            Cell::N { v } | Cell::S { v } | Cell::D { v } | Cell::Ts { v } => v.len(),
            Cell::E { v, .. } => v.len(),
            Cell::B { .. } | Cell::Null => 0,
        };
        let cells = self.overlays.values().flat_map(|o| o.cells.values());
        // Held by the layout, the index, the last values and IronCalc.
        cells.map(|(v, _)| 512 + text(v) * 4).sum()
    }

    /// `overlays` made to fit the sheet as its grid is now, in their order, beside those of the
    /// other sheets but the ones that are `going`.
    fn fitted(&self, sheet: u32, overlays: Vec<Overlay>, going: &BTreeSet<u32>) -> Vec<Overlay> {
        let grid = &self.tabs[sheet as usize].grid;
        let elsewhere = self.overlays.iter();
        let elsewhere = elsewhere.filter(|(s, _)| **s != sheet && !going.contains(s));
        let mut left = MAX_OVERLAY_CELLS.saturating_sub(
            elsewhere
                .flat_map(|(_, o)| &o.list)
                .map(|o| u64::from(o.size().0) * u64::from(o.size().1))
                .sum(),
        );
        let mut out: Vec<Overlay> = Vec::with_capacity(overlays.len());
        for mut o in overlays {
            let (rows, cols) = o.size();
            let (r0, c0) = (o.anchor.r, o.anchor.c);
            let end = (r0.saturating_add(rows), c0.saturating_add(cols));
            let typed = |rows: u32, cols: u32| {
                grid.cells
                    .range((r0, 0)..(r0.saturating_add(rows), 0))
                    .any(|((_, c), x)| {
                        *c >= c0 && *c < c0.saturating_add(cols) && !x.input.is_empty()
                    })
            };
            // A typed cell is never covered, not even by the error: such a pivot shows nothing.
            if r0 >= MAX_ROWS || c0 >= MAX_COLS || typed(1, 1) {
                continue;
            }
            if let OverlayOutcome::Placed(l) = &o.outcome {
                let meets = |x: &Overlay| {
                    let (xr, xc) = x.size();
                    r0 < x.anchor.r + xr
                        && x.anchor.r < end.0
                        && c0 < x.anchor.c + xc
                        && x.anchor.c < end.1
                };
                let cells = u64::from(l.rows) * u64::from(l.cols);
                if end.0 > MAX_ROWS
                    || end.1 > MAX_COLS
                    || typed(rows, cols)
                    || out.iter().any(meets)
                {
                    o.outcome = OverlayOutcome::Error(SPILL);
                } else if cells > left {
                    o.outcome = OverlayOutcome::Error(NOT_AVAILABLE);
                } else {
                    left -= cells;
                }
            }
            out.push(o);
        }
        out
    }

    /// Puts `overlays` into IronCalc in place of the sheet's old ones, without evaluating.
    /// `false`: they show the same cells, only their age may differ.
    fn replace_overlays(
        &mut self,
        sheet: u32,
        overlays: Vec<Overlay>,
        going: &BTreeSet<u32>,
    ) -> Result<bool, String> {
        let list = self.fitted(sheet, overlays, going);
        let same = |a: &Overlay, b: &Overlay| {
            a.object == b.object
                && a.anchor == b.anchor
                && a.outcome == b.outcome
                && a.styles == b.styles
        };
        let old = self.overlays.remove(&sheet).unwrap_or_default();
        if old.list.len() == list.len() && old.list.iter().zip(&list).all(|(a, b)| same(a, b)) {
            if !list.is_empty() {
                self.overlays.insert(sheet, SheetOverlays { list, ..old });
            }
            return Ok(false);
        }
        let mut new = SheetOverlays::index(list);
        // Cells an overlay leaves get back what the grid holds; a style under a new one goes out
        // of the model (never out of the grid).
        let mut write: BTreeSet<(u32, u32)> = old.cells.keys().copied().collect();
        let under = self.tabs[sheet as usize].grid.cells.keys();
        write.extend(under.filter(|(r, c)| old.covers(*r, *c) || new.covers(*r, *c)));
        for (r, c) in write {
            let cell = match new.covers(r, c) {
                true => None,
                false => self.tabs[sheet as usize].grid.cells.get(&(r, c)).cloned(),
            };
            self.write_cell(sheet, r, c, cell.as_ref())?;
        }
        for ((r, c), (v, f)) in &mut new.cells {
            self.write_literal(sheet, *r, *c, v)?;
            let look = new.looks.get(&(*r, *c)).map(|i| &new.styles[*i]);
            if let Some(format) = look.and_then(|s| s.num_fmt.as_deref()) {
                *f = self.formatted(sheet, *r, *c, v, format)?;
            }
        }
        // Values report themselves when they are worked out again; looks do not.
        for k in old.looks.keys().chain(new.looks.keys()) {
            if old.look(k.0, k.1) != new.look(k.0, k.1) {
                self.unreported.insert((sheet, k.0, k.1));
            }
        }
        if !new.list.is_empty() {
            self.overlays.insert(sheet, new);
        }
        Ok(true)
    }

    /// The text of the value just written to a cell in a number format; `None` when it is the
    /// value's own, or the format cannot be read.
    fn formatted(
        &mut self,
        sheet: u32,
        r: u32,
        c: u32,
        v: &Cell,
        format: &str,
    ) -> Result<Option<String>, String> {
        let (Cell::N { v: plain } | Cell::D { v: plain }) = v else {
            return Ok(None);
        };
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        let style = Style {
            num_fmt: format.into(),
            ..Style::default()
        };
        let set = self.model.set_cell_style(sheet, row, col, &style);
        set.map_err(|e| format!("sheet model: {e}"))?;
        let text = self.model.get_formatted_cell_value(sheet, row, col).ok();
        Ok(text.filter(|t| t != plain && t != "#VALUE!"))
    }

    /// Puts a value into IronCalc that is never read as a formula, a number or a date it is not.
    fn write_literal(&mut self, sheet: u32, r: u32, c: u32, v: &Cell) -> Result<(), String> {
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        let number = match v {
            Cell::N { v } => v.trim().parse::<f64>().ok(),
            Cell::D { v } => date_serial(v),
            _ => None,
        };
        let m = &mut self.model;
        let done = match v {
            Cell::Null => m.set_user_input(sheet, row, col, String::new()),
            Cell::B { v } => m.update_cell_with_bool(sheet, row, col, *v),
            // The codes are this module's own.
            Cell::E { v, .. } => m.set_user_input(sheet, row, col, v.clone()),
            Cell::N { .. } | Cell::D { .. } if number.is_some_and(f64::is_finite) => {
                let n = number.expect("checked");
                m.update_cell_with_number(sheet, row, col, n)
            }
            // Past what a double holds.
            Cell::N { .. } if number.is_some() => m.set_user_input(sheet, row, col, "#NUM!".into()),
            // A leading `'` is taken off and the rest kept as text, whatever it looks like.
            Cell::N { v } | Cell::S { v } | Cell::D { v } | Cell::Ts { v } => {
                m.set_user_input(sheet, row, col, format!("'{v}"))
            }
        };
        done.map_err(|e| format!("sheet model: {e}"))?;
        if matches!(v, Cell::D { .. }) && number.is_some() {
            let style = Style {
                num_fmt: "yyyy-mm-dd".into(),
                ..Style::default()
            };
            self.model
                .set_cell_style(sheet, row, col, &style)
                .map_err(|e| format!("sheet model: {e}"))?;
        }
        Ok(())
    }
}
