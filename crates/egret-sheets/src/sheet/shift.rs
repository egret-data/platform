//! Reference shifting in sheet-tab formulas (S2-9): copy, fill, Ctrl+Enter, move, insert/delete
//! rows and columns, and tab renames.
//!
//! Formulas are rewritten token by token with IronCalc's own lexer, so everything that is not a
//! changed reference keeps the text the user typed (spacing, case, function names). IronCalc's
//! `Model` operations (`extend_to`, `insert_rows`, …) re-print every formula they touch and know
//! neither our 100,000 × 702 sheet edge nor data-tab references (`Orders[Revenue]`), so they are
//! not used here; the rules follow Excel:
//!
//! - relative parts follow an offset, `$` parts stay; a changed part past row 100,000 or column
//!   ZZ becomes `#REF!`;
//! - inserting moves refs at or after the insert point; a range grows when the insert is inside;
//! - deleting turns refs to deleted cells into `#REF!`; a range shrinks unless it is all deleted;
//!   `A:A` ignores row edits and `1:1` column edits;
//! - a move takes refs that lie wholly inside the moved block with it (absolute or not), and refs
//!   to the cells it overwrites become `#REF!`;
//! - a rename rewrites `Old!A1`, `'Old'!A1` and data-tab refs `Old[...]`, `'Old'[...]`.
//!
//! Text in `"strings"` and inside `[...]` (data-tab column names) is never touched.

use ironcalc_base::expressions::lexer::{Lexer, LexerMode};
use ironcalc_base::expressions::token::TokenType;
use ironcalc_base::expressions::utils::{number_to_column, quote_name};
use ironcalc_base::language::{get_language, Language};
use ironcalc_base::locale::{get_locale, Locale};

use crate::dto::CellRange;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};

/// The axis an insert or delete works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Rows,
    Cols,
}

/// One kind of change to apply to the references of a formula.
#[derive(Debug, Clone, Copy)]
pub enum Edit<'a> {
    /// The formula is copied `dr` rows and `dc` columns away.
    Offset { dr: i64, dc: i64 },
    /// `count` rows or columns are inserted before zero-based index `at` of tab `tab` (a name).
    Insert {
        tab: &'a str,
        axis: Axis,
        at: u32,
        count: u32,
    },
    /// Zero-based `at .. at + count` rows or columns of tab `tab` are deleted.
    Delete {
        tab: &'a str,
        axis: Axis,
        at: u32,
        count: u32,
    },
    /// The cells of `src` on tab `from` move by (`dr`, `dc`) to tab `to`.
    Move {
        from: &'a str,
        src: CellRange,
        to: &'a str,
        dr: i64,
        dc: i64,
    },
    /// Unqualified refs get `tab!` (a formula moved away from `tab`).
    Qualify { tab: &'a str },
    /// Refs to `tab!` lose the name (the formula lives on `tab`).
    Unqualify { tab: &'a str },
    /// Names renamed `(old, new)`, all applied in one pass, so swaps work. `sheets` are sheet
    /// tabs (`Name!A1`); `tables` are data tabs and table objects (`Name[Col]`). A migrated
    /// sheet and its table share a name, so the two kinds never rewrite each other's refs.
    Rename {
        sheets: &'a [(String, String)],
        tables: &'a [(String, String)],
    },
}

fn same_tab(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// One end of a reference, one-based like A1 notation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pt {
    row: i64,
    col: i64,
    abs_row: bool,
    abs_col: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Cell,
    /// `A1:B2`.
    Area,
    /// `A:C`: rows are not part of the reference.
    Cols,
    /// `1:3`: columns are not part of the reference.
    Rows,
}

struct Ref {
    /// The sheet as written (unquoted), if any.
    sheet: Option<String>,
    form: Form,
    a: Pt,
    b: Pt,
    /// Characters it takes as written, the sheet name included.
    len: usize,
}

enum Outcome {
    Same,
    /// New ends and, when it changes, the new sheet qualifier (`Some(None)` drops it).
    Changed {
        a: Pt,
        b: Pt,
        sheet: Option<Option<String>>,
    },
    RefError,
}

pub(super) fn lexer_env() -> (&'static Locale, &'static Language) {
    // Both are compiled into IronCalc; "en" is always there.
    let locale = get_locale("en").expect("IronCalc has the en locale");
    let language = get_language("en").expect("IronCalc has the en language");
    (locale, language)
}

/// The rewritten formula, or `None` when `input` is not a formula or nothing changed. `here` is
/// the name of the tab the formula lives on (what unqualified refs point at).
pub fn rewrite(input: &str, here: &str, edit: &Edit<'_>) -> Option<String> {
    rewrite_seen(input, here, edit, &mut |_| {})
}

/// `input` as a formula with its `=`, when IronCalc reads it as one: `+A1` and `-A1` are formulas
/// too.
pub fn as_formula(input: &str) -> Option<std::borrow::Cow<'_, str>> {
    let signed = input.len() > 1 && input.starts_with(['+', '-']);
    match input.starts_with('=') {
        true => Some(input.into()),
        false => signed.then(|| format!("={input}").into()),
    }
}

/// The cells formula `input` points at: the tab as written (`None` on the formula's own tab) and
/// the zero-based range. Data-tab references (`Orders[Revenue]`) are not cells. A formula IronCalc's
/// lexer panics on (`=Inputs!INDIRECT("A1")`) is shown as refused and points at nothing.
pub fn refs(input: &str) -> Vec<(Option<String>, CellRange)> {
    let mut out = Vec::new();
    let read = crate::sheet::whitelist::parse_guarded(|| {
        rewrite_seen(input, "", &Edit::Offset { dr: 0, dc: 0 }, &mut |r| {
            let row = |p: &Pt| (p.row - 1).clamp(0, MAX_R - 1) as u32;
            let col = |p: &Pt| (p.col - 1).clamp(0, MAX_C - 1) as u32;
            let (mut r0, mut r1) = (row(&r.a).min(row(&r.b)), row(&r.a).max(row(&r.b)));
            let (mut c0, mut c1) = (col(&r.a).min(col(&r.b)), col(&r.a).max(col(&r.b)));
            if !uses_rows(r.form) {
                (r0, r1) = (0, MAX_ROWS - 1);
            }
            if !uses_cols(r.form) {
                (c0, c1) = (0, MAX_COLS - 1);
            }
            out.push((r.sheet.clone(), CellRange { r0, c0, r1, c1 }));
        })
    });
    if read.is_err() {
        out.clear();
    }
    out
}

/// Characters each cell reference of formula `input` takes as written, the sheet name included.
pub(crate) fn ref_lengths(input: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let still = Edit::Offset { dr: 0, dc: 0 };
    rewrite_seen(input, "", &still, &mut |r| out.push(r.len));
    out
}

/// [`rewrite`], calling `seen` with every cell reference it meets.
fn rewrite_seen(
    input: &str,
    here: &str,
    edit: &Edit<'_>,
    seen: &mut dyn FnMut(&Ref),
) -> Option<String> {
    let body = input.strip_prefix('=')?;
    if let Edit::Rename { sheets, tables } = edit {
        // Cheap skip: no old name appears at all.
        let low = body.to_lowercase();
        if !sheets
            .iter()
            .chain(tables.iter())
            .any(|(old, _)| low.contains(&old.to_lowercase()))
        {
            return None;
        }
    }
    let chars: Vec<char> = body.chars().collect();
    let (locale, language) = lexer_env();
    let mut lexer = Lexer::new("", LexerMode::A1, locale, language);
    let mut out = String::with_capacity(input.len() + 8);
    out.push('=');
    let mut changed = false;
    let mut p = 0;
    while p < chars.len() {
        let ch = chars[p];
        if ch.is_whitespace() {
            out.push(ch);
            p += 1;
            continue;
        }
        if ch == '[' {
            let end = bracket_end(&chars, p);
            out.extend(&chars[p..end]);
            p = end;
            continue;
        }
        if ch == '"' {
            let end = string_end(&chars, p);
            out.extend(&chars[p..end]);
            p = end;
            continue;
        }
        // A data-tab reference `'Name'[...]` or `Name[...]`.
        let name_end = if ch == '\'' {
            Some(quoted_end(&chars, p))
        } else if ch.is_alphabetic() || ch == '_' {
            let mut e = p;
            while e < chars.len()
                && (chars[e].is_alphanumeric() || chars[e] == '_' || chars[e] == '.')
            {
                e += 1;
            }
            Some(e)
        } else {
            None
        };
        if let Some(e) = name_end.filter(|e| chars.get(*e) == Some(&'[')) {
            let written: String = chars[p..e].iter().collect();
            let name = if ch == '\'' {
                unquote(&written)
            } else {
                written.clone()
            };
            match renamed(edit, &name, true) {
                Some(new) => {
                    out.push_str(&quote_name(new));
                    changed = true;
                }
                None => out.push_str(&written),
            }
            let end = bracket_end(&chars, e);
            out.extend(&chars[e..end]);
            p = end;
            continue;
        }
        let rest: String = chars[p..].iter().collect();
        lexer.set_formula(&rest);
        let token = lexer.next_token();
        let n = (lexer.get_position().max(1) as usize).min(chars.len() - p);
        let text: String = chars[p..p + n].iter().collect();
        match token {
            TokenType::Illegal(_) => {
                out.push_str(&rest);
                break;
            }
            TokenType::EOF => break,
            TokenType::Reference {
                sheet,
                row,
                column,
                absolute_column,
                absolute_row,
            } => {
                let pt = Pt {
                    row: row.into(),
                    col: column.into(),
                    abs_row: absolute_row,
                    abs_col: absolute_column,
                };
                let r = Ref {
                    sheet,
                    form: Form::Cell,
                    a: pt,
                    b: pt,
                    len: n,
                };
                seen(&r);
                changed |= emit(&mut out, &text, &r, here, edit);
            }
            TokenType::Range { sheet, left, right } => {
                let refpart = split_sheet(&text).1;
                let form = if !refpart.chars().any(|c| c.is_ascii_digit()) {
                    Form::Cols
                } else if !refpart.chars().any(|c| c.is_ascii_alphabetic()) {
                    Form::Rows
                } else {
                    Form::Area
                };
                let r = Ref {
                    sheet,
                    form,
                    a: Pt {
                        row: left.row.into(),
                        col: left.column.into(),
                        abs_row: left.absolute_row,
                        abs_col: left.absolute_column,
                    },
                    b: Pt {
                        row: right.row.into(),
                        col: right.column.into(),
                        abs_row: right.absolute_row,
                        abs_col: right.absolute_column,
                    },
                    len: n,
                };
                seen(&r);
                changed |= emit(&mut out, &text, &r, here, edit);
            }
            _ => out.push_str(&text),
        }
        p += n;
    }
    changed.then_some(out)
}

/// Write the reference `text` (maybe rewritten) to `out`; true when it changed.
fn emit(out: &mut String, text: &str, r: &Ref, here: &str, edit: &Edit<'_>) -> bool {
    match transform(r, here, edit) {
        Outcome::Same => {
            out.push_str(text);
            false
        }
        Outcome::RefError => {
            out.push_str("#REF!");
            true
        }
        Outcome::Changed { a, b, sheet } => {
            let (prefix, refpart) = split_sheet(text);
            match &sheet {
                None => out.push_str(prefix),
                Some(None) => {}
                Some(Some(name)) => {
                    out.push_str(&quote_name(name));
                    out.push('!');
                }
            }
            if a == r.a && b == r.b {
                out.push_str(refpart);
            } else {
                out.push_str(&render(r.form, &a, &b));
            }
            true
        }
    }
}

fn col_text(p: &Pt) -> String {
    let letters = number_to_column(p.col as i32).unwrap_or_default();
    if p.abs_col {
        format!("${letters}")
    } else {
        letters
    }
}

fn row_text(p: &Pt) -> String {
    if p.abs_row {
        format!("${}", p.row)
    } else {
        p.row.to_string()
    }
}

fn render(form: Form, a: &Pt, b: &Pt) -> String {
    match form {
        Form::Cell => format!("{}{}", col_text(a), row_text(a)),
        Form::Area => format!(
            "{}{}:{}{}",
            col_text(a),
            row_text(a),
            col_text(b),
            row_text(b)
        ),
        Form::Cols => format!("{}:{}", col_text(a), col_text(b)),
        Form::Rows => format!("{}:{}", row_text(a), row_text(b)),
    }
}

const MAX_R: i64 = MAX_ROWS as i64;
const MAX_C: i64 = MAX_COLS as i64;

fn uses_rows(form: Form) -> bool {
    form != Form::Cols
}

fn uses_cols(form: Form) -> bool {
    form != Form::Rows
}

/// The new name of sheet (`table` false) or table `name`, if this edit renames it.
fn renamed<'a>(edit: &Edit<'a>, name: &str, table: bool) -> Option<&'a str> {
    match edit {
        Edit::Rename { sheets, tables } => (if table { *tables } else { *sheets })
            .iter()
            .find(|(old, _)| same_tab(old, name))
            .map(|(_, new)| new.as_str()),
        _ => None,
    }
}

/// Whether one-based `p` lies in zero-based `rect`.
fn inside(p: &Pt, form: Form, rect: &CellRange) -> bool {
    let span = |v: i64, lo: u32, hi: u32| (i64::from(lo) + 1..=i64::from(hi) + 1).contains(&v);
    let rows = !uses_rows(form) || span(p.row, rect.r0, rect.r1);
    let cols = !uses_cols(form) || span(p.col, rect.c0, rect.c1);
    // A whole-column or whole-row reference is never inside a block of cells.
    form != Form::Cols && form != Form::Rows && rows && cols
}

/// Where the cells `range` of tab `tab` are after `edit`, by the rules of a formula over them:
/// their tab and range, or `None` where the formula shows `#REF!`. `tab` is named as in `edit`.
pub(crate) fn follow(tab: &str, range: &CellRange, edit: &Edit<'_>) -> Option<(String, CellRange)> {
    let end = |r: u32, c: u32| Pt {
        row: i64::from(r) + 1,
        col: i64::from(c) + 1,
        abs_row: true,
        abs_col: true,
    };
    let area = Ref {
        sheet: None,
        form: Form::Area,
        a: end(range.r0, range.c0),
        b: end(range.r1, range.c1),
        len: 0,
    };
    match transform(&area, tab, edit) {
        Outcome::Same => Some((tab.to_string(), *range)),
        Outcome::Changed { a, b, sheet } => {
            let line = |v: i64| u32::try_from(v - 1).ok();
            let range = CellRange {
                r0: line(a.row)?,
                c0: line(a.col)?,
                r1: line(b.row)?,
                c1: line(b.col)?,
            };
            Some((sheet.flatten().unwrap_or_else(|| tab.to_string()), range))
        }
        Outcome::RefError => None,
    }
}

fn transform(r: &Ref, here: &str, edit: &Edit<'_>) -> Outcome {
    let tab = r.sheet.as_deref().unwrap_or(here);
    let (mut a, mut b) = (r.a, r.b);
    match *edit {
        Edit::Offset { dr, dc } => {
            for p in [&mut a, &mut b] {
                if uses_rows(r.form) && !p.abs_row {
                    p.row += dr;
                }
                if uses_cols(r.form) && !p.abs_col {
                    p.col += dc;
                }
            }
            if a == r.a && b == r.b {
                return Outcome::Same;
            }
            for (new, old) in [(a, r.a), (b, r.b)] {
                if new.row != old.row && !(1..=MAX_R).contains(&new.row) {
                    return Outcome::RefError;
                }
                if new.col != old.col && !(1..=MAX_C).contains(&new.col) {
                    return Outcome::RefError;
                }
            }
        }
        Edit::Insert {
            tab: t,
            axis,
            at,
            count,
        } => {
            if !same_tab(tab, t) {
                return Outcome::Same;
            }
            let (on, max) = match axis {
                Axis::Rows => (uses_rows(r.form), MAX_R),
                Axis::Cols => (uses_cols(r.form), MAX_C),
            };
            if !on {
                return Outcome::Same;
            }
            let first = i64::from(at) + 1;
            let n = i64::from(count);
            let single = r.form == Form::Cell;
            for (i, p) in [&mut a, &mut b].into_iter().enumerate() {
                let v = match axis {
                    Axis::Rows => &mut p.row,
                    Axis::Cols => &mut p.col,
                };
                // Refs already outside our sheet are left as they are.
                if *v > max || *v < first {
                    continue;
                }
                *v += n;
                if *v > max {
                    if single || i == 0 {
                        return Outcome::RefError;
                    }
                    *v = max;
                }
            }
            if a == r.a && b == r.b {
                return Outcome::Same;
            }
        }
        Edit::Delete {
            tab: t,
            axis,
            at,
            count,
        } => {
            if !same_tab(tab, t) {
                return Outcome::Same;
            }
            let (on, max) = match axis {
                Axis::Rows => (uses_rows(r.form), MAX_R),
                Axis::Cols => (uses_cols(r.form), MAX_C),
            };
            if !on {
                return Outcome::Same;
            }
            let lo = i64::from(at) + 1;
            let hi = i64::from(at) + i64::from(count);
            let n = i64::from(count);
            let pick = |p: &Pt| match axis {
                Axis::Rows => p.row,
                Axis::Cols => p.col,
            };
            let (x, y) = (pick(&a), pick(&b));
            if x > max || y > max || x > y {
                return Outcome::Same;
            }
            let (nx, ny) = if r.form == Form::Cell {
                if (lo..=hi).contains(&x) {
                    return Outcome::RefError;
                }
                let v = if x > hi { x - n } else { x };
                (v, v)
            } else {
                if x >= lo && y <= hi {
                    return Outcome::RefError;
                }
                let nx = if x < lo {
                    x
                } else if x <= hi {
                    lo
                } else {
                    x - n
                };
                let ny = if y < lo {
                    y
                } else if y <= hi {
                    lo - 1
                } else {
                    y - n
                };
                (nx, ny)
            };
            if (nx, ny) == (x, y) {
                return Outcome::Same;
            }
            match axis {
                Axis::Rows => {
                    a.row = nx;
                    b.row = ny;
                }
                Axis::Cols => {
                    a.col = nx;
                    b.col = ny;
                }
            }
        }
        Edit::Move {
            from,
            src,
            to,
            dr,
            dc,
        } => {
            let in_src =
                same_tab(tab, from) && inside(&r.a, r.form, &src) && inside(&r.b, r.form, &src);
            if in_src {
                for p in [&mut a, &mut b] {
                    p.row += dr;
                    p.col += dc;
                }
                // Across tabs the ref names its new tab (unqualified refs here pointed at `from`).
                let sheet = (!same_tab(from, to)).then(|| Some(to.to_string()));
                return Outcome::Changed { a, b, sheet };
            }
            let dst = CellRange {
                r0: (i64::from(src.r0) + dr) as u32,
                c0: (i64::from(src.c0) + dc) as u32,
                r1: (i64::from(src.r1) + dr) as u32,
                c1: (i64::from(src.c1) + dc) as u32,
            };
            if same_tab(tab, to) && inside(&r.a, r.form, &dst) && inside(&r.b, r.form, &dst) {
                return Outcome::RefError;
            }
            return Outcome::Same;
        }
        Edit::Qualify { tab: t } => {
            if r.sheet.is_some() {
                return Outcome::Same;
            }
            return Outcome::Changed {
                a,
                b,
                sheet: Some(Some(t.to_string())),
            };
        }
        Edit::Unqualify { tab: t } => {
            if !r.sheet.as_deref().is_some_and(|s| same_tab(s, t)) {
                return Outcome::Same;
            }
            return Outcome::Changed {
                a,
                b,
                sheet: Some(None),
            };
        }
        Edit::Rename { .. } => {
            return match r.sheet.as_deref().and_then(|s| renamed(edit, s, false)) {
                Some(new) => Outcome::Changed {
                    a,
                    b,
                    sheet: Some(Some(new.to_string())),
                },
                None => Outcome::Same,
            };
        }
    }
    Outcome::Changed { a, b, sheet: None }
}

/// Split `Sheet!A1` / `'My sheet'!A1` into the prefix (with `!`) and the reference part.
fn split_sheet(text: &str) -> (&str, &str) {
    if text.starts_with('\'') {
        let chars: Vec<char> = text.chars().collect();
        let end = quoted_end(&chars, 0);
        let byte: usize = chars[..end].iter().map(|c| c.len_utf8()).sum();
        if text[byte..].starts_with('!') {
            return (&text[..=byte], &text[byte + 1..]);
        }
        return ("", text);
    }
    match text.find('!') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text),
    }
}

/// Index just past the quoted name starting at `p` (`''` is an escaped quote).
fn quoted_end(chars: &[char], p: usize) -> usize {
    let mut i = p + 1;
    while i < chars.len() {
        if chars[i] == '\'' {
            if chars.get(i + 1) == Some(&'\'') {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

fn unquote(written: &str) -> String {
    let inner = written
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(written);
    inner.replace("''", "'")
}

/// Index just past the string literal starting at `p` (`""` is an escaped quote).
fn string_end(chars: &[char], p: usize) -> usize {
    let mut i = p + 1;
    while i < chars.len() {
        if chars[i] == '"' {
            if chars.get(i + 1) == Some(&'"') {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

/// Index just past the bracket group starting at `p`; `'` escapes the next char (Excel rule).
fn bracket_end(chars: &[char], p: usize) -> usize {
    let mut depth = 0usize;
    let mut i = p;
    while i < chars.len() {
        match chars[i] {
            '\'' => i += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

/// How many cells `areas` cover together.
pub fn covered(areas: &[CellRange]) -> u64 {
    let mut rows: Vec<u64> = areas
        .iter()
        .flat_map(|a| [u64::from(a.r0), u64::from(a.r1) + 1])
        .collect();
    rows.sort_unstable();
    rows.dedup();
    let mut by_column: Vec<&CellRange> = areas.iter().collect();
    by_column.sort_unstable_by_key(|a| a.c0);
    rows.windows(2)
        .map(|w| {
            // Between two edges every row has the same areas.
            let (mut wide, mut done) = (0u64, 0u64);
            for a in &by_column {
                if u64::from(a.r0) <= w[0] && u64::from(a.r1) + 1 >= w[1] {
                    let (from, to) = (u64::from(a.c0).max(done), u64::from(a.c1) + 1);
                    if to > from {
                        wide += to - from;
                        done = to;
                    }
                }
            }
            wide * (w[1] - w[0])
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covered_counts_a_cell_once() {
        let a = |r0, c0, r1, c1| CellRange { r0, c0, r1, c1 };
        assert_eq!(covered(&[]), 0);
        assert_eq!(covered(&[a(0, 0, 9, 9)]), 100);
        assert_eq!(covered(&[a(0, 0, 9, 9), a(2, 2, 3, 3), a(0, 0, 9, 9)]), 100);
        // Overlapping corners, a gap, and one far away.
        assert_eq!(covered(&[a(0, 0, 1, 1), a(1, 1, 2, 2)]), 7);
        assert_eq!(covered(&[a(0, 0, 0, 0), a(0, 5, 0, 6), a(50, 0, 50, 0)]), 4);
        assert_eq!(covered(&[a(0, 0, u32::MAX, 0)]), 1 << 32);
    }

    fn off(f: &str, dr: i64, dc: i64) -> String {
        rewrite(f, "S", &Edit::Offset { dr, dc }).unwrap_or_else(|| f.to_string())
    }

    fn rows(f: &str, ins: bool, at: u32, count: u32) -> String {
        let e = if ins {
            Edit::Insert {
                tab: "S",
                axis: Axis::Rows,
                at,
                count,
            }
        } else {
            Edit::Delete {
                tab: "S",
                axis: Axis::Rows,
                at,
                count,
            }
        };
        rewrite(f, "S", &e).unwrap_or_else(|| f.to_string())
    }

    #[test]
    fn offset_moves_relative_parts_only() {
        assert_eq!(off("=A1+$A$1+A$1+$A1", 2, 1), "=B3+$A$1+B$1+$A3");
        assert_eq!(off("=SUM(A1:B2)", 1, 0), "=SUM(A2:B3)");
        assert_eq!(off("=SUM(A:A)+SUM(1:1)", 3, 2), "=SUM(C:C)+SUM(4:4)");
        assert_eq!(off("=Other!A1", 1, 0), "=Other!A2");
        assert_eq!(off("='Q1 plan'!b2", 1, 0), "='Q1 plan'!B3");
        assert_eq!(off("=sum( a1 , 2 )", 1, 0), "=sum( A2 , 2 )");
        assert_eq!(rewrite("=1+2", "S", &Edit::Offset { dr: 1, dc: 1 }), None);
        assert_eq!(rewrite("A1", "S", &Edit::Offset { dr: 1, dc: 1 }), None);
    }

    #[test]
    fn strings_and_brackets_are_not_references() {
        assert_eq!(off("=\"A1\"&A1&[A1]", 1, 0), "=\"A1\"&A2&[A1]");
        assert_eq!(off("=SUM(Orders[Q1])+B1", 1, 0), "=SUM(Orders[Q1])+B2");
        assert_eq!(
            off("=SUM('Sales 2026'[A1 'x])+B1", 0, 1),
            "=SUM('Sales 2026'[A1 'x])+C1"
        );
    }

    #[test]
    fn past_the_edge_is_ref_error() {
        assert_eq!(off("=A1", -1, 0), "=#REF!");
        assert_eq!(off("=A1", 100_000, 0), "=#REF!");
        assert_eq!(off("=A100000", 0, 0), "=A100000");
        assert_eq!(off("=ZY1", 0, 1), "=ZZ1");
        assert_eq!(off("=ZZ1", 0, 1), "=#REF!");
        assert_eq!(off("=$A$1", 100_000, 800), "=$A$1");
    }

    #[test]
    fn insert_rows_moves_refs_at_or_after_and_grows_ranges() {
        assert_eq!(rows("=A1+A2+A3", true, 1, 2), "=A1+A4+A5");
        assert_eq!(rows("=SUM(A1:A10)", true, 4, 1), "=SUM(A1:A11)");
        assert_eq!(rows("=SUM(A5:A10)", true, 4, 1), "=SUM(A6:A11)");
        assert_eq!(rows("=$A$2", true, 0, 1), "=$A$3");
        assert_eq!(rows("=SUM(A:A)", true, 0, 5), "=SUM(A:A)");
        assert_eq!(rows("=SUM(2:3)", true, 0, 1), "=SUM(3:4)");
        assert_eq!(rows("=A99999", true, 0, 5), "=#REF!");
        assert_eq!(rows("=SUM(A1:A99999)", true, 0, 5), "=SUM(A6:A100000)");
        assert_eq!(rows("=Other!A5", true, 0, 1), "=Other!A5");
    }

    #[test]
    fn delete_rows_gives_ref_errors_and_shrinks_ranges() {
        assert_eq!(rows("=A1+A2+A3", false, 1, 1), "=A1+#REF!+A2");
        assert_eq!(rows("=SUM(A1:A10)", false, 4, 2), "=SUM(A1:A8)");
        assert_eq!(rows("=SUM(A5:A10)", false, 4, 2), "=SUM(A5:A8)");
        assert_eq!(rows("=SUM(A1:A5)", false, 4, 2), "=SUM(A1:A4)");
        assert_eq!(rows("=SUM(A5:A6)", false, 4, 2), "=SUM(#REF!)");
        assert_eq!(rows("=SUM(B:B)", false, 0, 3), "=SUM(B:B)");
        assert_eq!(rows("=s!a9", false, 0, 3), "=s!A6");
    }

    #[test]
    fn delete_cols_on_mixed_refs() {
        let e = Edit::Delete {
            tab: "S",
            axis: Axis::Cols,
            at: 1,
            count: 1,
        };
        assert_eq!(
            rewrite("=$C1+C$1+B1+A1", "S", &e).unwrap(),
            "=$B1+B$1+#REF!+A1"
        );
        assert_eq!(rewrite("=SUM(1:1)", "S", &e), None);
    }

    #[test]
    fn move_takes_refs_inside_the_block_and_breaks_refs_to_overwritten_cells() {
        let src = CellRange {
            r0: 0,
            c0: 0,
            r1: 1,
            c1: 0,
        };
        let e = Edit::Move {
            from: "S",
            src,
            to: "S",
            dr: 2,
            dc: 2,
        };
        let m = |f: &str, here: &str| rewrite(f, here, &e).unwrap_or_else(|| f.to_string());
        assert_eq!(m("=A1+$A$2+SUM(A1:A2)+A3", "S"), "=C3+$C$4+SUM(C3:C4)+A3");
        assert_eq!(m("=SUM(A1:A3)", "S"), "=SUM(A1:A3)", "partly inside stays");
        assert_eq!(m("=C3+C5", "S"), "=#REF!+C5", "overwritten cell");
        assert_eq!(m("=S!A1+A1", "T"), "=S!C3+A1");
        let e = Edit::Move {
            from: "S",
            src,
            to: "T",
            dr: 0,
            dc: 0,
        };
        assert_eq!(rewrite("=A1", "S", &e).unwrap(), "=T!A1");
        assert_eq!(rewrite("=S!A1", "T", &e).unwrap(), "=T!A1");
        assert_eq!(
            rewrite("=A1", "T", &e).unwrap(),
            "=#REF!",
            "T!A1 is overwritten"
        );
    }

    #[test]
    fn rename_rewrites_sheet_and_data_tab_refs_and_quotes_when_needed() {
        let sheets = vec![("Inputs".to_string(), "Q1 plan".to_string())];
        let tables = vec![
            ("Orders".to_string(), "Sales".to_string()),
            ("Sales".to_string(), "Orders".to_string()),
        ];
        let e = Edit::Rename {
            sheets: &sheets,
            tables: &tables,
        };
        let r = |f: &str| rewrite(f, "X", &e);
        assert_eq!(
            r("=Inputs!A1+'inputs'!A1:B2+\"Inputs!A1\"").unwrap(),
            "='Q1 plan'!A1+'Q1 plan'!A1:B2+\"Inputs!A1\""
        );
        assert_eq!(
            r("=SUM(Orders[Revenue])+COUNT('Sales'[Id])").unwrap(),
            "=SUM(Sales[Revenue])+COUNT(Orders[Id])",
            "a swap in one pass"
        );
        assert_eq!(r("=A1+Inputs2!A1"), None);
        assert_eq!(
            r("=Orders!A1+Sales!A1"),
            None,
            "a table's rename leaves a sheet of that name alone"
        );
        assert_eq!(
            r("=Inputs[Col]"),
            None,
            "a sheet's rename leaves a table of that name alone"
        );
        let list = vec![("A".to_string(), "It's".to_string())];
        let e = Edit::Rename {
            sheets: &list,
            tables: &[],
        };
        assert_eq!(rewrite("=A!B1", "X", &e).unwrap(), "='It''s'!B1");
    }

    #[test]
    fn qualify_adds_the_old_tab_to_unqualified_refs() {
        let e = Edit::Qualify { tab: "My tab" };
        assert_eq!(
            rewrite("=A1+Other!B1+SUM(C1:C2)", "T", &e).unwrap(),
            "='My tab'!A1+Other!B1+SUM('My tab'!C1:C2)"
        );
    }

    #[test]
    fn an_illegal_tail_is_kept_verbatim() {
        assert_eq!(off("=A1+'unterminated", 1, 0), "=A2+'unterminated");
    }
}
