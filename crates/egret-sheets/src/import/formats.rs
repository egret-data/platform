//! G7b B6: the formats of an XLSX worksheet ([`RawFormats`], read by [`super::xlsx_formats`]) on
//! the grid of the new tab, and the notices about what did not come across.
//!
//! Number formats go only where the value kept the kind it has in the file. The values
//! [`super::detect::convert`] made change in three places, always toward what the file holds: a
//! column of mixed kinds keeps each cell's kind, a header cell the user did not name keeps its
//! text, and a cell hidden under a merge is empty.

use std::collections::BTreeMap;

use super::detect::{detect, typed, Settings, Typed};
use super::xlsx::is_percent_format;
use super::xlsx_formats::{RawBorder, RawFormats, RawStyle, RawWhen, RuleKind};
use super::{
    group_thousands, ImportColumnType as T, ImportCommit, ImportWarning, ImportWarningCode,
    RawCell, RawSheet,
};
use crate::dto::{BorderSide, BorderStyle, CellRange, HAlign, VAlign, Wrap};
use crate::sheet::content::{Grid, StoredBorders, StoredFrozen, StyleAttrs, MAX_COLS, MAX_ROWS};
use crate::sheet::merges;

/// Colour of a border whose colour the file leaves automatic.
const AUTO_BORDER: &str = "#000000";

/// What was left out or changed, for the preview and the commit alike.
pub fn notices(f: &RawFormats) -> Vec<ImportWarning> {
    let mut out = Vec::new();
    let mut push = |code, count: u64, message: String| {
        if count > 0 {
            out.push(ImportWarning {
                code,
                message,
                column: None,
                count: Some(count),
            });
        }
    };
    let l = &f.losses;
    push(
        ImportWarningCode::FormatsChanged,
        l.changed,
        format!(
            "The {} changed to the closest Egret format.",
            if l.changed == 1 {
                "format of 1 cell was".to_string()
            } else {
                format!("formats of {} cells were", group_thousands(l.changed))
            }
        ),
    );
    push(
        ImportWarningCode::FormatsDropped,
        l.dropped,
        if l.dropped == 1 {
            "1 cell lost all or part of its format.".into()
        } else {
            format!(
                "{} cells lost all or part of their format.",
                group_thousands(l.dropped)
            )
        },
    );
    push(
        ImportWarningCode::MergesDropped,
        l.merges,
        merges_message(l.merges),
    );
    let rules = rules_left_out(f);
    let total = rules.values().sum();
    let names: Vec<&str> = rules.keys().map(|(_, name)| *name).collect();
    push(
        ImportWarningCode::RulesDropped,
        total,
        format!(
            "{} not kept yet: {}.",
            if total == 1 {
                "1 conditional formatting rule is".to_string()
            } else {
                format!(
                    "{} conditional formatting rules are",
                    group_thousands(total)
                )
            },
            names.join(", ")
        ),
    );
    out
}

fn merges_message(n: u64) -> String {
    if n == 1 {
        "1 merged area was left out; its cells keep their values.".into()
    } else {
        format!(
            "{} merged areas were left out; their cells keep their values.",
            group_thousands(n)
        )
    }
}

/// The notice of a file whose formats could not be read.
pub fn unreadable_notice() -> ImportWarning {
    ImportWarning {
        code: ImportWarningCode::StylesUnreadable,
        message: "The formats in this file could not be read; only the values are imported.".into(),
        column: None,
        count: None,
    }
}

/// The rules an import leaves out, counted by what the user calls them, in a fixed order.
///
/// Stored rules plug in here (G7b B2): once a sheet can hold them, [`apply`] maps
/// `RawFormats::rules` with B2's validator and only the refused ones are counted below.
fn rules_left_out(f: &RawFormats) -> BTreeMap<(u8, &'static str), u64> {
    let mut out = BTreeMap::new();
    for r in &f.rules {
        let name = match r.when {
            RawWhen::Number { .. } => (0, "number rules"),
            RawWhen::Text { .. } => (1, "text rules"),
            RawWhen::Empty | RawWhen::NotEmpty => (2, "empty cell rules"),
            RawWhen::Formula { .. } => (3, "custom formulas"),
            RawWhen::Scale { .. } => (4, "colour scales"),
        };
        *out.entry(name).or_insert(0) += 1;
    }
    for (kind, n) in &f.losses.rules {
        let name = match kind {
            RuleKind::DataBar => (5, "data bars"),
            RuleKind::IconSet => (6, "icon sets"),
            RuleKind::TopBottom => (7, "top or bottom values"),
            RuleKind::Duplicates => (8, "duplicate values"),
            RuleKind::Dates => (9, "date rules"),
            RuleKind::Average => (10, "above or below average"),
            RuleKind::OverLimit => (11, "rules over the limit"),
            RuleKind::Other => (12, "other rules"),
        };
        *out.entry(name).or_insert(0) += n;
    }
    out
}

/// The file has a look of its own: the tab then holds what the file holds, without the bold,
/// frozen header and the column names an import gives a plain file.
fn has_look(f: &RawFormats) -> bool {
    !(f.cells.is_empty()
        && f.merges.is_empty()
        && f.col_widths.is_empty()
        && f.row_heights.is_empty()
        && f.hidden_cols.is_empty()
        && f.hidden_rows.is_empty()
        && f.frozen == (0, 0))
}

/// What a column of the file holds, to tell a type the user changed from the one it has.
#[derive(Default, Clone, Copy)]
struct Held {
    /// A number that is not a percent.
    plain_number: bool,
    /// A date with a time.
    time: bool,
    /// Anything but text.
    typed: bool,
    /// Text and other kinds together, which the preview reads as text and the user left so:
    /// every cell keeps its own kind (a title over a column of numbers).
    mixed: bool,
}

fn held(sheet: &RawSheet) -> Vec<Held> {
    let mut out = vec![Held::default(); sheet.width()];
    for row in &sheet.rows {
        for (cell, h) in row.iter().zip(&mut out) {
            match cell {
                RawCell::Number(_, percent) => {
                    h.typed = true;
                    h.plain_number |= percent.is_none();
                }
                RawCell::Date(_, time) => {
                    h.typed = true;
                    h.time |= time;
                }
                RawCell::Time(..) => {
                    h.typed = true;
                    h.plain_number = true;
                    h.time = true;
                }
                RawCell::Bool(_) => h.typed = true,
                RawCell::Empty | RawCell::Text(_) | RawCell::Error(_) => {}
            }
        }
    }
    out
}

fn raw_cell(sheet: &RawSheet, r: u32, c: u32) -> &RawCell {
    sheet
        .rows
        .get(r as usize)
        .and_then(|row| row.get(c as usize))
        .unwrap_or(&RawCell::Empty)
}

/// The type that keeps a cell that is not text as it is.
fn own_type(cell: &RawCell) -> Option<T> {
    match cell {
        RawCell::Number(..) | RawCell::Time(..) => Some(T::Number),
        RawCell::Date(_, false) => Some(T::Date),
        RawCell::Date(_, true) => Some(T::Datetime),
        RawCell::Bool(_) => Some(T::Boolean),
        RawCell::Empty | RawCell::Text(_) | RawCell::Error(_) => None,
    }
}

/// Whether the file's number format `code` still fits `cell` once its column is read as `ty`.
fn keeps_num_fmt(cell: &RawCell, ty: T, held: Held, code: &str) -> bool {
    match (cell, ty) {
        (RawCell::Empty, T::Text) => !held.typed,
        (RawCell::Empty | RawCell::Error(_), _) => true,
        (RawCell::Text(_), T::Text) => true,
        // A column of percents read as numbers: the user asked for the plain number.
        (RawCell::Number(..), T::Number) => held.plain_number || !is_percent_format(code),
        (RawCell::Number(..), T::Percent) => is_percent_format(code),
        (RawCell::Date(_, time), T::Date) => !time,
        (RawCell::Date(..), T::Datetime) => held.time,
        (RawCell::Time(..), T::Number | T::Datetime) => true,
        (RawCell::Bool(_), T::Boolean) => true,
        _ => false,
    }
}

fn side(b: &Option<RawBorder>) -> Option<BorderSide> {
    let b = b.as_ref()?;
    let style = match b.style.as_str() {
        "thin" => BorderStyle::Thin,
        "medium" => BorderStyle::Medium,
        "thick" => BorderStyle::Thick,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "double" => BorderStyle::Double,
        _ => return None,
    };
    Some(BorderSide {
        color: b.color.clone().unwrap_or_else(|| AUTO_BORDER.into()),
        style,
    })
}

fn attrs(s: &RawStyle) -> StyleAttrs {
    StyleAttrs {
        num_fmt: s.num_fmt.clone(),
        b: s.b,
        i: s.i,
        u: s.u,
        h: StyleAttrs::h_code(match s.h.as_deref() {
            Some("left") => Some(HAlign::Left),
            Some("center") => Some(HAlign::Center),
            Some("right") => Some(HAlign::Right),
            _ => None,
        }),
        font: s.font.clone(),
        size: s.size.and_then(|z| u8::try_from(z).ok()),
        color: s.color.clone(),
        fill: s.fill.clone(),
        strike: s.strike,
        v: match s.v.as_deref() {
            Some("top") => Some(VAlign::Top),
            Some("middle") => Some(VAlign::Middle),
            _ => None,
        },
        wrap: s.wrap.then_some(Wrap::Wrap),
        borders: StoredBorders {
            bottom: side(&s.borders.bottom),
            left: side(&s.borders.left),
            right: side(&s.borders.right),
            top: side(&s.borders.top),
        },
    }
}

/// Column of the file → column of the tab. Columns past the file's values follow the chosen
/// ones, so a width set to their right stays where it was when every column is imported.
struct Columns {
    chosen: BTreeMap<u32, u32>,
    width: u32,
}

impl Columns {
    fn new(sheet: &RawSheet, commit: &ImportCommit) -> Self {
        Self {
            chosen: (0u32..)
                .zip(&commit.columns)
                .map(|(new, c)| (c.index, new))
                .collect(),
            width: u32::try_from(sheet.width()).unwrap_or(u32::MAX),
        }
    }

    fn get(&self, c: u32) -> Option<u32> {
        if c < self.width {
            return self.chosen.get(&c).copied();
        }
        let new = c - self.width + self.chosen.len() as u32;
        (new < MAX_COLS).then_some(new)
    }

    /// The columns `c0..=c1` still have in the tab; `Err` when they are no longer side by side,
    /// `Ok(None)` when none is left.
    fn span(&self, c0: u32, c1: u32) -> Result<Option<(u32, u32)>, ()> {
        let mut out: Option<(u32, u32)> = None;
        for new in (c0..=c1).filter_map(|c| self.get(c)) {
            out = match out {
                None => Some((new, new)),
                Some((a, b)) if new == b + 1 => Some((a, new)),
                Some(_) => return Err(()),
            };
        }
        Ok(out)
    }
}

/// Put the file's formats on `grid`, which [`super::detect::convert`]'s first step filled with
/// the values. Rows keep their place; columns follow the user's choice. Returns the notice of
/// merges that choice broke up, which the preview could not know.
pub(super) fn apply(
    grid: &mut Grid,
    f: &RawFormats,
    sheet: &RawSheet,
    commit: &ImportCommit,
) -> Option<ImportWarning> {
    if !has_look(f) {
        return None;
    }
    let cols = Columns::new(sheet, commit);
    let mut held = held(sheet);
    let found = detect(sheet);
    let st = Settings::of(commit);
    if commit.header {
        for (j, col) in (0u32..).zip(&commit.columns) {
            let raw = raw_cell(sheet, 0, col.index);
            let named = found
                .columns
                .get(col.index as usize)
                .is_some_and(|c| c.name != col.name);
            let cell = grid.cells.entry((0, j)).or_default();
            cell.style = StyleAttrs::default();
            if !named {
                // The name is ours (a column letter, a ` (2)`): the cell stays as it is.
                cell.input = match typed(raw, T::Text, &st) {
                    Typed::Value(input, _) => input,
                    _ => String::new(),
                };
            }
        }
    }
    for (j, col) in (0u32..).zip(&commit.columns) {
        let at = col.index as usize;
        let as_found = found.columns.get(at).is_some_and(|c| c.detected == T::Text);
        let Some(h) = held.get_mut(at) else { continue };
        h.mixed = col.r#type == T::Text && as_found && h.typed;
        if !h.mixed {
            continue;
        }
        for r in u32::from(commit.header)..sheet.rows.len() as u32 {
            let raw = raw_cell(sheet, r, col.index);
            if let Some(ty) = own_type(raw) {
                if let Typed::Value(input, num_fmt) = typed(raw, ty, &st) {
                    let cell = grid.cells.entry((r, j)).or_default();
                    cell.input = input;
                    cell.style.num_fmt = num_fmt;
                }
            }
        }
    }
    grid.frozen = StoredFrozen {
        rows: f.frozen.0.min(MAX_ROWS - 1),
        columns: (0u32..)
            .zip(&commit.columns)
            .take_while(|(_, c)| c.index < f.frozen.1)
            .count() as u32,
    };

    let styles: Vec<StyleAttrs> = f.styles.iter().map(attrs).collect();
    for &(r, c, s) in &f.cells {
        let (Some(j), Some(base)) = (cols.get(c), styles.get(s as usize)) else {
            continue;
        };
        let raw = raw_cell(sheet, r, c);
        // The header row is text whatever the column's type is.
        let ty = match commit.columns.get(j as usize) {
            Some(col) if !(commit.header && r == 0) => col.r#type,
            _ => T::Text,
        };
        let mut style = base.clone();
        let cell = grid.cells.entry((r, j)).or_default();
        if let Some(code) = &style.num_fmt {
            let held = held.get(c as usize).copied().unwrap_or_default();
            // The header row is no part of the column the user gave a type.
            let own = held.mixed || (commit.header && r == 0);
            // A time whose format has a date the file's date system does not: only the time shows.
            let no_date = matches!(raw, RawCell::Time(_, shown) if shown != code);
            if no_date || (!own && !keeps_num_fmt(raw, ty, held, code)) {
                // The conversion's own format (an ISO date, `0%`), but not the file's percent
                // it passes on for a number.
                style.num_fmt = cell
                    .style
                    .num_fmt
                    .take()
                    .filter(|_| !matches!((raw, ty), (RawCell::Number(..), T::Number)));
            }
        } else {
            style.num_fmt = cell.style.num_fmt.take();
        }
        cell.style = style;
    }

    let mut broken = 0;
    for &(r0, c0, r1, c1) in &f.merges {
        let area = match cols.span(c0, c1) {
            Ok(Some((c0, c1))) => CellRange { r0, c0, r1, c1 },
            Ok(None) => continue,
            Err(()) => {
                broken += 1;
                continue;
            }
        };
        if merges::is_one_cell(&area) {
            continue;
        }
        // A hidden cell holds no input (a header name lands there when a title is merged).
        for r in area.r0..=area.r1 {
            for (&(_, c), cell) in grid.cells.range_mut((r, area.c0)..=(r, area.c1)) {
                if (r, c) != (area.r0, area.c0) {
                    cell.input.clear();
                }
            }
        }
        grid.merges.push(area);
    }

    for (&c, &w) in &f.col_widths {
        if let Some(j) = cols.get(c) {
            grid.col_widths.insert(j, w);
        }
    }
    // Hidden is size 0 in a sheet tab.
    for &c in &f.hidden_cols {
        if let Some(j) = cols.get(c) {
            grid.col_widths.insert(j, 0);
        }
    }
    grid.row_heights = f.row_heights.clone();
    grid.row_heights
        .extend(f.hidden_rows.iter().map(|&r| (r, 0)));

    (broken > 0).then(|| ImportWarning {
        code: ImportWarningCode::MergesDropped,
        message: merges_message(broken),
        column: None,
        count: Some(broken),
    })
}
