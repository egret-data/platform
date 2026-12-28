//! G7b B7: a sheet tab as an XLSX file that looks like the tab. Every cell stays at its own
//! address (a selection too: its first cell is not moved to A1), and no row of column letters is
//! added.
//!
//! The writer runs in `rust_xlsxwriter`'s constant-memory mode, where a row already passed cannot
//! change: a merge is written when its first row is reached, then each of its cells over it. The
//! library keeps every merged cell in memory, which is why their total is limited.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet, XlsxError};
use serde_json::Value;

use super::format::{classify, column_num_format, CellValue, DATE_FORMAT};
use super::tables::{Look, PlacedCell};
use super::xlsx::{fit_text, set_sheet_name, workbook_beside, write_typed, xlsx_err, CellLook};
use super::{
    check_columns, rules, Counts, ExportColumn, ExportWarning, Result, WriteError, Written,
    XLSX_MAX_DATA_ROWS,
};
use crate::dto::{BorderSide, BorderStyle, Cell, CellRange, ColumnType, HAlign, VAlign, Wrap};
use crate::import::detect::number_text;
use crate::import::xlsx_formats::MAX_MERGED_CELLS;
use crate::sheet::cond::Banding;
use crate::sheet::content::{Grid, StyleAttrs, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT};
use crate::sheet::overlay::date_serial;

/// What a cell without a font or a size shows (the grid font). The file's default is the same,
/// so only a font the user chose is one in the file.
const DEFAULT_FONT: &str = "Inter";
const DEFAULT_SIZE: u8 = 10;
/// The library's default column width, in pixels. With it, widths use the 7 px digit the import
/// reads them with.
const LIBRARY_COL_PX: u32 = 64;
/// Excel's tallest row (409.5 pt) in pixels; the library holds its widest column (255
/// characters, 1,790 px) itself.
const MAX_ROW_PX: u32 = 546;
/// Cells the alternating colours of one file may colour, blank ones included.
const MAX_BANDED_CELLS: u64 = 200_000;
/// Cells between looks at the stop flag.
const CHECK_EVERY: usize = 1024;

/// A sheet tab, or a part of it, ready to write. Rows and columns are the sheet's own.
#[derive(Debug, Clone, Default)]
pub struct StyledSheet {
    /// `(row, column, value, index in styles)`, by row then column.
    pub cells: Vec<(u32, u32, Cell, usize)>,
    pub styles: Vec<StyleAttrs>,
    /// Sorted by first row, no overlaps.
    pub merges: Vec<CellRange>,
    /// Pixels, 0 = hidden.
    pub col_widths: BTreeMap<u32, u32>,
    pub row_heights: BTreeMap<u32, u32>,
    /// (rows, columns).
    pub frozen: (u32, u32),
    /// Rows of the sheet's own cells the file covers, blank ones included.
    pub rows: u64,
    pub columns: u32,
    /// The row cap cut the sheet.
    pub truncated: bool,
    /// Merges past the limit, or cut by the edge of the selection or by the row cap.
    pub merges_left_out: u64,
    /// First rule first.
    pub rules: Vec<rules::FileRule>,
    /// Conditional formatting rules and alternating colours that touch the file's cells and are
    /// not in it.
    pub rules_left_out: u64,
}

impl StyledSheet {
    /// `grid` with the viewer's `value`s: the whole tab (as far as anything is written), or
    /// `selection`; at most `max_rows` rows. `name` is the tab's, `hidden` the ids of the rules
    /// the viewer may not have ([`crate::sheet::model::SheetModel::hidden_rules`]), `tables` the
    /// cells under connected tables, which are not the sheet's own.
    pub fn new<'v>(
        grid: &Grid,
        value: impl Fn(u32, u32) -> Option<&'v Cell>,
        selection: Option<CellRange>,
        max_rows: u64,
        name: &str,
        hidden: &BTreeSet<String>,
        tables: &[CellRange],
    ) -> Self {
        let bands = Bands::new(grid, selection, max_rows);
        // A table lies over the cells of its place.
        let under = |r: u32, c: u32| tables.iter().any(|t| rules::holds(t, (r, c)));
        let mut own_rows = None;
        let range = match selection {
            Some(r) => r,
            None => {
                let shown = grid.cells.iter().filter(|(&(r, c), cell)| {
                    (!cell.style.is_default() || !matches!(value(r, c), None | Some(Cell::Null)))
                        && !under(r, c)
                });
                let corners = shown
                    .map(|(&k, _)| k)
                    .chain(grid.merges.iter().map(|m| (m.r1, m.c1)))
                    .chain(bands.whole.iter().map(|(_, r)| (r.r1, r.c1)));
                let own = corners.reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)));
                own_rows = Some(own.map_or(0, |(r1, _)| u64::from(r1) + 1));
                // The columns of the tables get their widths; their rows are not the sheet's own.
                let last_column = tables.iter().map(|t| t.c1).max();
                let all = match (own, last_column) {
                    (Some((r1, c1)), c) => Some((r1, c1.max(c.unwrap_or(0)))),
                    (None, c) => c.map(|c| (0, c)),
                };
                let Some((r1, c1)) = all else {
                    // Rules on an empty tab are kept: the file is there to be filled in.
                    let (rules, rules_left_out) =
                        rules::of(grid, name, &value, None, hidden, tables);
                    return Self {
                        rules,
                        rules_left_out: rules_left_out + bands.left_out,
                        ..Self::default()
                    };
                };
                CellRange {
                    r0: 0,
                    c0: 0,
                    r1,
                    c1,
                }
            }
        };
        let height = own_rows.unwrap_or(u64::from(range.r1 - range.r0) + 1);
        let rows = height.min(max_rows);
        // The last row written; `max_rows` is at least 1.
        let last = range.r0 + (rows.max(1) - 1) as u32;
        let mut out = Self {
            rows,
            columns: range.c1 - range.c0 + 1,
            truncated: height > rows,
            ..Self::default()
        };

        let part = CellRange { r1: last, ..range };
        let part = (selection.is_some() || out.truncated).then_some(part);
        let (rules, left_out) = rules::of(grid, name, &value, part, hidden, tables);
        out.rules = rules;
        out.rules_left_out = left_out + bands.left_out;

        // By look, whether it gets the format of a date, and its alternating colour.
        let mut index: HashMap<(&StyleAttrs, bool, Option<&str>), usize> = HashMap::new();
        let mut written = BTreeSet::new();
        for (&(r, c), cell) in grid.cells.range((range.r0, 0)..=(last, u32::MAX)) {
            if c < range.c0 || c > range.c1 || under(r, c) {
                continue;
            }
            let v = value(r, c).cloned().unwrap_or(Cell::Null);
            if v == Cell::Null && cell.style.is_default() {
                continue;
            }
            let (v, is_date) = match real_date(&v) {
                Some(serial) => (serial, cell.style.num_fmt.is_none()),
                None => (v, false),
            };
            // The cell's own fill is the stronger one.
            let band = bands.fill(r, c).filter(|_| cell.style.fill.is_none());
            if band.is_some() {
                written.insert((r, c));
            }
            let style = *index
                .entry((&cell.style, is_date, band))
                .or_insert_with(|| {
                    let mut style = cell.style.clone();
                    if let Some(fill) = band {
                        style.fill = Some(fill.into());
                    }
                    if is_date {
                        style.num_fmt = Some(DATE_FORMAT.into());
                    }
                    out.styles.push(style);
                    out.styles.len() - 1
                });
            out.cells.push((r, c, v, style));
        }
        let own_fill = |k: &(u32, u32)| grid.cells.get(k).is_some_and(|c| c.style.fill.is_some());
        let plain = StyleAttrs::default();
        let mut blank: HashMap<&str, usize> = HashMap::new();
        for (r, c, fill) in bands.cells() {
            if r > last || written.contains(&(r, c)) || own_fill(&(r, c)) || under(r, c) {
                continue;
            }
            let style = *blank.entry(fill).or_insert_with(|| {
                out.styles.push(StyleAttrs {
                    fill: Some(fill.into()),
                    ..plain.clone()
                });
                out.styles.len() - 1
            });
            out.cells.push((r, c, Cell::Null, style));
        }
        out.cells.sort_by_key(|&(r, c, ..)| (r, c));

        let mut merged = 0;
        for m in &grid.merges {
            if m.r1 < range.r0 || m.r0 > range.r1 || m.c1 < range.c0 || m.c0 > range.c1 {
                continue;
            }
            let area = u64::from(m.r1 - m.r0 + 1) * u64::from(m.c1 - m.c0 + 1);
            let whole = m.r0 >= range.r0 && m.r1 <= last && m.c0 >= range.c0 && m.c1 <= range.c1;
            if !whole || merged + area > MAX_MERGED_CELLS {
                out.merges_left_out += 1;
                continue;
            }
            merged += area;
            out.merges.push(*m);
        }

        // Egret's default column is wider than Excel's: written out, the file looks like the tab
        // and long numbers do not turn into ####.
        for c in range.c0..=range.c1 {
            let w = grid.col_widths.get(&c).copied();
            out.col_widths.insert(c, w.unwrap_or(DEFAULT_COL_WIDTH));
        }
        if selection.is_none() {
            out.col_widths.extend(&grid.col_widths);
        }
        let lines = if selection.is_none() && !out.truncated {
            range.r0..=u32::MAX
        } else {
            range.r0..=last
        };
        out.row_heights = grid
            .row_heights
            .range(lines)
            .map(|(r, h)| (*r, *h))
            .collect();
        // A pane whose first row or column is not in the file would freeze blank cells.
        out.frozen = (
            if range.r0 < grid.frozen.rows {
                grid.frozen.rows
            } else {
                0
            },
            if range.c0 < grid.frozen.columns {
                grid.frozen.columns
            } else {
                0
            },
        );
        out
    }
}

/// The alternating colours a file shows, as fills.
struct Bands<'g> {
    /// With the part of its range that is in the file.
    whole: Vec<(&'g Banding, CellRange)>,
    left_out: u64,
}

impl<'g> Bands<'g> {
    /// Those of `grid` on `selection`. One that is not wholly inside [`MAX_BANDED_CELLS`] with
    /// those before it is left out.
    fn new(grid: &'g Grid, selection: Option<CellRange>, max_rows: u64) -> Self {
        let mut out = Self {
            whole: Vec::new(),
            left_out: 0,
        };
        let first = selection.map_or(0, |s| s.r0);
        let last = u64::from(first) + max_rows.max(1) - 1;
        let last = u32::try_from(last).unwrap_or(u32::MAX);
        let mut cells = 0;
        for band in &grid.banding {
            let b = &band.range;
            let s = selection.unwrap_or(*b);
            let on = CellRange {
                r0: b.r0.max(s.r0),
                c0: b.c0.max(s.c0),
                r1: b.r1.min(s.r1).min(last),
                c1: b.c1.min(s.c1),
            };
            if on.r0 > on.r1 || on.c0 > on.c1 {
                continue;
            }
            let size = u64::from(on.r1 - on.r0 + 1) * u64::from(on.c1 - on.c0 + 1);
            if cells + size > MAX_BANDED_CELLS {
                out.left_out += 1;
                continue;
            }
            cells += size;
            out.whole.push((band, on));
        }
        out
    }

    fn of_row(band: &'g Banding, r: u32) -> &'g str {
        let at = r - band.range.r0;
        match &band.header {
            Some(header) if at == 0 => header,
            Some(_) if at % 2 == 1 => &band.first,
            None if at.is_multiple_of(2) => &band.first,
            _ => &band.second,
        }
    }

    fn fill(&self, r: u32, c: u32) -> Option<&'g str> {
        let holds = |on: &CellRange| (on.r0..=on.r1).contains(&r) && (on.c0..=on.c1).contains(&c);
        let found = self.whole.iter().find(|(_, on)| holds(on));
        found.map(|(band, _)| Self::of_row(band, r))
    }

    fn cells(&self) -> impl Iterator<Item = (u32, u32, &'g str)> + '_ {
        self.whole.iter().flat_map(|&(band, on)| {
            (on.r0..=on.r1)
                .flat_map(move |r| (on.c0..=on.c1).map(move |c| (r, c, Self::of_row(band, r))))
        })
    }
}

pub(super) fn color(hex: &str) -> Color {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).map_or(Color::Default, Color::RGB)
}

fn border(s: BorderStyle) -> FormatBorder {
    match s {
        BorderStyle::Thin => FormatBorder::Thin,
        BorderStyle::Medium => FormatBorder::Medium,
        BorderStyle::Thick => FormatBorder::Thick,
        BorderStyle::Dashed => FormatBorder::Dashed,
        BorderStyle::Dotted => FormatBorder::Dotted,
        BorderStyle::Double => FormatBorder::Double,
    }
}

fn format(s: &StyleAttrs) -> Format {
    let mut f = Format::new()
        .set_font_name(s.font.as_deref().unwrap_or(DEFAULT_FONT))
        .set_font_size(s.size.unwrap_or(DEFAULT_SIZE));
    if s.b {
        f = f.set_bold();
    }
    if s.i {
        f = f.set_italic();
    }
    if s.u {
        f = f.set_underline(rust_xlsxwriter::FormatUnderline::Single);
    }
    if s.strike {
        f = f.set_font_strikethrough();
    }
    if let Some(c) = &s.color {
        f = f.set_font_color(color(c));
    }
    if let Some(c) = &s.fill {
        f = f.set_background_color(color(c));
    }
    if let Some(code) = &s.num_fmt {
        f = f.set_num_format(code);
    }
    f = match s.halign() {
        Some(HAlign::Left) => f.set_align(FormatAlign::Left),
        Some(HAlign::Center) => f.set_align(FormatAlign::Center),
        Some(HAlign::Right) => f.set_align(FormatAlign::Right),
        None => f,
    };
    f = match s.v {
        Some(VAlign::Top) => f.set_align(FormatAlign::Top),
        Some(VAlign::Middle) => f.set_align(FormatAlign::VerticalCenter),
        // Excel's default too.
        Some(VAlign::Bottom) | None => f,
    };
    // Excel has no "clip": such a cell overflows there.
    if s.wrap == Some(Wrap::Wrap) {
        f = f.set_text_wrap();
    }
    let side = |b: &Option<BorderSide>| b.as_ref().map(|b| (border(b.style), color(&b.color)));
    if let Some((b, c)) = side(&s.borders.top) {
        f = f.set_border_top(b).set_border_top_color(c);
    }
    if let Some((b, c)) = side(&s.borders.right) {
        f = f.set_border_right(b).set_border_right_color(c);
    }
    if let Some((b, c)) = side(&s.borders.bottom) {
        f = f.set_border_bottom(b).set_border_bottom_color(c);
    }
    if let Some((b, c)) = side(&s.borders.left) {
        f = f.set_border_left(b).set_border_left_color(c);
    }
    f
}

/// A date (the label of a pivot's date group) as the number Excel keeps for it. Text before
/// March 1900: Excel's calendar is a day off there.
pub(super) fn real_date(v: &Cell) -> Option<Cell> {
    let Cell::D { v } = v else { return None };
    let serial = date_serial(v).filter(|n| *n >= 61.0)?;
    Some(Cell::N {
        v: serial.to_string(),
    })
}

/// Write `sheet` to `path`, its one worksheet named after `name`. `Ok(None)`: `stop` was set.
pub fn write_styled_sheet(
    path: &Path,
    name: &str,
    sheet: &StyledSheet,
    stop: &AtomicBool,
) -> Result<Option<Written>> {
    BookWriter::new(path, name)?.finish(sheet, &[], 0, stop)
}

/// The file of a sheet tab: the worksheets of its tables one after another, then its own, which
/// is the first one all the same. In constant-memory mode each worksheet has a temp file of its
/// own, so memory holds one row of a table however many it has.
pub struct BookWriter {
    wb: Workbook,
    path: PathBuf,
    plain: Format,
    counts: Counts,
    /// The columns and the next row of the worksheet that is being written.
    table: Option<(Vec<(ColumnType, CellLook)>, u32)>,
    worksheets: usize,
}

impl BookWriter {
    /// A file at `path` for the tab `name`.
    pub fn new(path: &Path, name: &str) -> Result<Self> {
        let plain = format(&StyleAttrs::default());
        let mut wb = workbook_beside(path)?;
        wb.set_default_format(&plain, DEFAULT_ROW_HEIGHT, LIBRARY_COL_PX)
            .map_err(xlsx_err)?;
        let ws = wb.add_worksheet_with_constant_memory().map_err(xlsx_err)?;
        set_sheet_name(ws, name)?;
        Ok(Self {
            wb,
            path: path.to_path_buf(),
            plain,
            counts: Counts::default(),
            table: None,
            worksheets: 1,
        })
    }

    fn look(&self, num_fmt: Option<&str>) -> CellLook {
        CellLook {
            format: num_fmt.map(|f| self.plain.clone().set_num_format(f)),
            plain: Some(self.plain.clone()),
        }
    }

    /// The next worksheet: a table with its header. `name` is one Excel takes
    /// ([`super::tables::SheetNames`]).
    pub fn table(&mut self, name: &str, columns: &[ExportColumn], widths: &[u32]) -> Result<()> {
        check_columns(columns)?;
        let bold = self.plain.clone().set_bold();
        let ws = self
            .wb
            .add_worksheet_with_constant_memory()
            .map_err(xlsx_err)?;
        ws.set_name(name).map_err(xlsx_err)?;
        for (c, w) in widths.iter().enumerate() {
            set_width(ws, c as u16, *w).map_err(xlsx_err)?;
        }
        for (c, column) in columns.iter().enumerate() {
            let (label, cut) = fit_text(&column.label);
            self.counts.truncated += u64::from(cut);
            ws.write_string_with_format(0, c as u16, label, &bold)
                .map_err(xlsx_err)?;
        }
        let looks = columns.iter().map(|c| {
            let num_fmt = column_num_format(c.ty, c.format.as_ref());
            (c.ty, self.look(num_fmt.as_deref()))
        });
        self.table = Some((looks.collect(), 1));
        self.worksheets += 1;
        Ok(())
    }

    /// Rows of the table begun last.
    pub fn rows(&mut self, rows: &[Vec<Value>]) -> Result<()> {
        let (columns, next) = self
            .table
            .as_mut()
            .ok_or(WriteError::OutOfOrder("rows before a table"))?;
        let ws = self
            .wb
            .worksheet_from_index(self.worksheets - 1)
            .map_err(xlsx_err)?;
        for row in rows {
            if u64::from(*next) > XLSX_MAX_DATA_ROWS {
                return Err(WriteError::TooManyRows {
                    limit: XLSX_MAX_DATA_ROWS,
                });
            }
            for (c, (v, (ty, look))) in row.iter().zip(columns.iter()).enumerate() {
                write_typed(ws, *next, c as u16, v, *ty, look, &mut self.counts)
                    .map_err(xlsx_err)?;
            }
            *next += 1;
        }
        Ok(())
    }

    /// Write the tab itself with the cells of its tables in place (by row), and save the file.
    /// `table_rows` are the rows of the tables in it. `Ok(None)`: `stop` was set.
    pub fn finish(
        mut self,
        sheet: &StyledSheet,
        placed: &[PlacedCell],
        table_rows: u64,
        stop: &AtomicBool,
    ) -> Result<Option<Written>> {
        self.counts.merges = sheet.merges_left_out;
        self.counts.rules = sheet.rules_left_out;
        let mut looks: HashMap<&Look, CellLook> = HashMap::new();
        for p in placed {
            looks.entry(&p.look).or_insert_with(|| match &p.look {
                Look::Caption => self.look(None),
                Look::Header => CellLook {
                    format: None,
                    plain: Some(self.plain.clone().set_bold()),
                },
                Look::Body(num_fmt) => self.look(num_fmt.as_deref()),
            });
        }
        let ws = self.wb.worksheet_from_index(0).map_err(xlsx_err)?;
        let placed = placed.iter().map(|p| (p, &looks[&p.look]));
        let written = write_all(ws, sheet, placed, &self.plain, &mut self.counts, stop);
        if !written.map_err(xlsx_err)? {
            return Ok(None);
        }
        self.wb.save(&self.path).map_err(xlsx_err)?;
        let Self {
            wb, path, counts, ..
        } = self;
        // Its temp files go with it.
        drop(wb);
        Ok(Some(Written {
            rows: sheet.rows + table_rows,
            bytes: std::fs::metadata(path)?.len(),
            warnings: counts.list(),
        }))
    }
}

fn set_width(ws: &mut Worksheet, c: u16, px: u32) -> std::result::Result<(), XlsxError> {
    if px == LIBRARY_COL_PX {
        // As a set width the library would leave this one unmarked, and a reader take the
        // column for one of default width.
        ws.set_column_autofit_width(c, px)?;
    } else {
        ws.set_column_width_pixels(c, px)?;
    }
    Ok(())
}

fn write_all<'p>(
    ws: &mut Worksheet,
    sheet: &StyledSheet,
    placed: impl Iterator<Item = (&'p PlacedCell, &'p CellLook)>,
    plain: &Format,
    counts: &mut Counts,
    stop: &AtomicBool,
) -> std::result::Result<bool, XlsxError> {
    for (&c, &w) in &sheet.col_widths {
        set_width(ws, c as u16, w)?;
    }
    for (&r, &h) in &sheet.row_heights {
        ws.set_row_height_pixels(r, h.min(MAX_ROW_PX))?;
    }
    if sheet.frozen != (0, 0) {
        ws.set_freeze_panes(sheet.frozen.0, sheet.frozen.1 as u16)?;
    }
    let formats: Vec<Format> = sheet.styles.iter().map(format).collect();
    let merge = |ws: &mut Worksheet, m: &CellRange| {
        // No format of its own: every cell of the merge is written with its own below.
        ws.merge_range(m.r0, m.c0 as u16, m.r1, m.c1 as u16, "", plain)
            .map(|_| ())
    };
    // A row once passed cannot change: merges, tables and own cells go down together.
    let mut merges = sheet.merges.iter().peekable();
    let mut placed = placed.peekable();
    let place = |ws: &mut Worksheet, (p, look): (&PlacedCell, &CellLook), counts: &mut Counts| {
        write_typed(ws, p.r, p.c as u16, &p.v, p.ty, look, counts)
    };
    let mut own = sheet.cells.iter().peekable();
    for i in 0usize.. {
        if i % CHECK_EVERY == 0 && stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let next = [
            own.peek().map(|c| c.0),
            placed.peek().map(|(p, _)| p.r),
            merges.peek().map(|m| m.r0),
        ];
        let Some(r) = next.into_iter().flatten().min() else {
            break;
        };
        if let Some(m) = merges.next_if(|m| m.r0 == r) {
            merge(ws, m)?;
        } else if let Some(p) = placed.next_if(|(p, _)| p.r == r) {
            place(ws, p, counts)?;
        } else if let Some((r, c, v, s)) = own.next() {
            write_cell(ws, *r, *c as u16, v, &formats[*s], counts)?;
        }
    }
    rules::write(ws, &sheet.rules)?;
    Ok(!stop.load(Ordering::Relaxed))
}

/// The double `text` stands for digit by digit.
pub(super) fn own_number(text: &str) -> Option<f64> {
    let x = text.parse::<f64>().ok().filter(|x| x.is_finite())?;
    (number_text(x) == text).then_some(x)
}

fn write_cell(
    ws: &mut Worksheet,
    r: u32,
    c: u16,
    v: &Cell,
    f: &Format,
    counts: &mut Counts,
) -> std::result::Result<(), XlsxError> {
    match v {
        Cell::Null => ws.write_blank(r, c, f)?,
        Cell::B { v } => ws.write_boolean_with_format(r, c, *v, f)?,
        Cell::N { v } => match classify(&Value::String(v.clone()), ColumnType::N) {
            CellValue::Number(_, x) => ws.write_number_with_format(r, c, x, f)?,
            // The sheet's own numbers are doubles: 0.1+0.2 has 17 digits and is still exactly
            // the number the cell holds. More digits than that came from a source: exact text.
            CellValue::LongNumber(t) => match own_number(&t) {
                Some(x) => ws.write_number_with_format(r, c, x, f)?,
                None => ws.write_string_with_format(r, c, t.into_owned(), f)?,
            },
            CellValue::NotANumber => {
                counts.not_a_number += 1;
                ws.write_blank(r, c, f)?
            }
            _ => ws.write_string_with_format(r, c, v, f)?,
        },
        // Always a string cell: `=1+1` and `00123` stay the text they are. An error is its code.
        Cell::S { v } | Cell::E { v, .. } | Cell::D { v } | Cell::Ts { v } => {
            let (text, cut) = fit_text(v);
            counts.truncated += u64::from(cut);
            ws.write_string_with_format(r, c, text, f)?
        }
    };
    Ok(())
}

/// Whether the CSV of `range` leaves formats out.
pub fn has_formats(grid: &Grid, range: CellRange) -> bool {
    grid.merges
        .iter()
        .any(|m| crate::sheet::merges::intersects(m, &range))
        || grid
            .cells
            .range((range.r0, 0)..=(range.r1, u32::MAX))
            .any(|(&(_, c), cell)| c >= range.c0 && c <= range.c1 && !cell.style.is_default())
}

/// The conditional formatting rules and alternating colours of `grid` that touch `range`.
pub fn rules_on(grid: &Grid, range: &CellRange) -> u64 {
    use crate::sheet::cond::CondTarget;
    let on = |r: &CellRange| crate::sheet::merges::intersects(r, range);
    let rules = grid.cond_formats.iter().filter(|r| match &r.target {
        CondTarget::Cells { ranges } => ranges.iter().any(on),
        CondTarget::Columns { .. } => false,
    });
    (rules.count() + grid.banding.iter().filter(|b| on(&b.range)).count()) as u64
}

/// The notice of a file whose table or tab has `n` rules or alternating colours.
pub fn rules_not_exported(n: u64) -> Option<ExportWarning> {
    let code = super::ExportWarningCode::RulesNotExported;
    (n > 0).then_some(ExportWarning { code, count: n })
}

/// The notice of a CSV file made from a formatted tab.
pub fn formats_not_in_csv() -> ExportWarning {
    ExportWarning {
        code: super::ExportWarningCode::FormatsNotInCsv,
        count: 0,
    }
}
