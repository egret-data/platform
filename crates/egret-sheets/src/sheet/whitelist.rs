//! Sheet-tab function whitelist (S2-3, spec §8, §10): a formula reaches IronCalc only when every
//! function it calls is published for sheet tabs and it does not reference the hidden sheet.
//!
//! [`is_supported`] reads the formula crate's registry for the sheet path: the 64 functions of
//! spec §8 (both paths) plus the cells-only functions G6 opens. `SHEET_FUNCTIONS` pins the 64.

/// Name of the hidden sheet that holds lifted values (spec §4.4).
pub const HIDDEN_SHEET: &str = "__x";

/// The functions both paths publish (spec §8), upper case.
#[cfg(test)]
const SHEET_FUNCTIONS: &[&str] = &[
    // Math (12)
    "SUM",
    "AVERAGE",
    "MIN",
    "MAX",
    "COUNT",
    "COUNTA",
    "ROUND",
    "ROUNDUP",
    "ROUNDDOWN",
    "INT",
    "ABS",
    "MOD",
    // Logic (8)
    "IF",
    "IFS",
    "IFERROR",
    "IFNA",
    "AND",
    "OR",
    "NOT",
    "SWITCH",
    // Text (16)
    "LEFT",
    "RIGHT",
    "MID",
    "LEN",
    "TRIM",
    "UPPER",
    "LOWER",
    "PROPER",
    "CONCAT",
    "CONCATENATE",
    "TEXTJOIN",
    "SUBSTITUTE",
    "FIND",
    "SEARCH",
    "TEXT",
    "VALUE",
    // Date (11)
    "DATE",
    "YEAR",
    "MONTH",
    "DAY",
    "TODAY",
    "NOW",
    "EOMONTH",
    "EDATE",
    "DATEDIF",
    "WEEKDAY",
    "DAYS",
    // Lookup (4)
    "XLOOKUP",
    "VLOOKUP",
    "INDEX",
    "MATCH",
    // Conditional aggregates (8)
    "SUMIF",
    "SUMIFS",
    "COUNTIF",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MINIFS",
    "MAXIFS",
    // Information (5)
    "ISBLANK",
    "ISNUMBER",
    "ISTEXT",
    "ISERROR",
    "ISNA",
];

/// Whether sheet tabs evaluate `name` (case-insensitive, `_xlfn.` prefixes ignored).
pub fn is_supported(name: &str) -> bool {
    egret_sheets_formula::registry::is_published(name, egret_sheets_formula::registry::Path::Sheet)
}

/// The most cells the ranges of one formula may cover, counted as written (spec §4.4 eval cap).
///
/// IronCalc walks every cell of a range for most functions (`AVERAGE`, `COUNTA`, `MATCH`,
/// `VLOOKUP`, ...); only some clip whole columns to the used area. So the count is the range as
/// written: four whole columns (`A:A` is 1,048,576 cells) fit, `A2:ZZ100000` does not.
pub const MAX_RANGE_CELLS: u64 = 4 * 1_048_576;

/// What the whitelist decided for one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Not a formula, or a formula IronCalc may evaluate as typed.
    Allowed,
    /// Calls a function Egret does not publish for sheet tabs (upper-case name, no `_xlfn.`).
    Unsupported(String),
    /// References the hidden sheet.
    HiddenRef,
    /// A formula IronCalc cannot parse.
    Unreadable,
    /// Its ranges cover more than [`MAX_RANGE_CELLS`] cells.
    RangeTooLarge,
    /// A range whose corners are computed (`A1:INDEX(...)`); its size cannot be checked.
    DynamicRange,
    /// Its loops would pass the workbook's step budget ([`crate::sheet::cost`]); holds the
    /// upper-case name of its most costly function.
    TooCostly(String),
    /// Calls a published function with an argument shape IronCalc evaluates differently from
    /// Microsoft's documented result (see [`argument_shape`]); holds the sentence for `m`.
    ArgumentShape { note: &'static str },
    /// Calls GAMMA.INV or the CHISQ.INV family with a typed shape past the solver's cap, as the
    /// formula's result (its root or a `&` chain; EGRET_PATCHES.md gamma-inv-relative); holds
    /// the sentence for `m`.
    InverseShape { note: &'static str },
}

impl Verdict {
    /// What IronCalc evaluates instead of the typed formula, and the sentence for `m`.
    pub fn substitute(&self) -> Option<(&'static str, String)> {
        match self {
            Verdict::Allowed => None,
            Verdict::Unsupported(name) => {
                Some(("=#NAME?", format!("Egret does not support {name} yet")))
            }
            Verdict::HiddenRef => Some((
                "=#REF!",
                "This formula refers to a sheet that does not exist".to_string(),
            )),
            Verdict::Unreadable => Some(("=#ERROR!", "This formula could not be read".into())),
            Verdict::RangeTooLarge => Some((
                "=#VALUE!",
                "This formula covers more than 4,194,304 cells; use smaller ranges".into(),
            )),
            Verdict::DynamicRange => Some((
                "=#VALUE!",
                "Ranges built by a formula are not supported; use a fixed range such as A1:B10"
                    .into(),
            )),
            Verdict::TooCostly(name) => {
                Some(("=#NUM!", crate::sheet::cost::too_costly_sentence(name)))
            }
            Verdict::ArgumentShape { note } => Some(("=#VALUE!", (*note).to_string())),
            Verdict::InverseShape { note } => Some(("=#NUM!", (*note).to_string())),
        }
    }
}

/// Where a formula sits: the model's sheet names in order (the hidden sheet last) and the cell.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// IronCalc sheet names in model order, ending with [`HIDDEN_SHEET`].
    pub sheets: &'a [String],
    /// Index of the formula's sheet in `sheets`.
    pub sheet: u32,
    /// 0-based row and column of the cell.
    pub row: u32,
    pub col: u32,
}

fn hidden(name: &str) -> bool {
    name.starts_with("__")
}

/// The formula IronCalc reads from `input` (mirrors `Model::formula_without_prefix`): the text
/// after a leading `=`, or the whole input when it starts with `+`/`-`. `None`: not a formula.
fn formula_of(input: &str) -> Option<(&str, bool)> {
    if let Some(body) = input.strip_prefix('=') {
        return (!body.is_empty()).then_some((body, true));
    }
    if input.len() > 1 && (input.starts_with('+') || input.starts_with('-')) {
        return Some((input, false));
    }
    None
}

/// Check one cell input as a formula on the first sheet at A1 (tests and one-sheet callers).
pub fn check(input: &str) -> Verdict {
    let sheets = ["Sheet1".to_string(), HIDDEN_SHEET.to_string()];
    check_in(
        input,
        &Context {
            sheets: &sheets,
            sheet: 0,
            row: 0,
            col: 0,
        },
    )
}

/// Check one cell input by walking the IronCalc parse tree, the same parser and retry
/// (append `)`) the model uses, so what is checked is what would run.
pub fn check_in(input: &str, ctx: &Context<'_>) -> Verdict {
    check_costed(input, ctx).0
}

/// [`check_in`] plus the weighted calls of an allowed formula, read from the same parse tree
/// (the cost guard sums them over the workbook before each evaluation).
pub fn check_costed(input: &str, ctx: &Context<'_>) -> (Verdict, Vec<crate::sheet::cost::Call>) {
    let (verdict, calls, ()) = check_reading(input, ctx, |_, _, _| ());
    (verdict, calls)
}

/// [`check_costed`] that also hands the parse tree of an allowed formula to `read`, with the
/// 1-based row and column of its cell.
pub(crate) fn check_reading<T: Default>(
    input: &str,
    ctx: &Context<'_>,
    read: impl FnOnce(&ironcalc_base::expressions::parser::Node, i32, i32) -> T,
) -> (Verdict, Vec<crate::sheet::cost::Call>, T) {
    let Some((formula, explicit)) = formula_of(input) else {
        return (Verdict::Allowed, Vec::new(), T::default());
    };
    if qualified_call_or_long_column(formula) {
        // IronCalc 0.9.1 panics on these (an i32 overflow in `column_to_number`) in debug
        // builds and wraps in release; refuse them before its parser sees them.
        return (Verdict::Unreadable, Vec::new(), T::default());
    }
    let mut out = T::default();
    let (verdict, calls) = check_parsed(formula, explicit, ctx, |node, row, col| {
        out = read(node, row, col);
    });
    (verdict, calls, out)
}

/// Letters a column may have (`XFD`).
const MAX_COLUMN_LETTERS: usize = 3;

/// Whether, outside string literals and quoted sheet names, a part of a sheet-qualified
/// reference (after its `!`, or after the `:` of `Sheet!A1:...`) starts, after an optional `$`,
/// with more letters than a column has, or is a name followed by `(`: a sheet-qualified call.
fn qualified_call_or_long_column(formula: &str) -> bool {
    let chars: Vec<char> = formula.chars().collect();
    // One part at `j`: whether it is refused, and where it ends.
    let part = |mut j: usize| -> (bool, usize) {
        if chars.get(j) == Some(&'$') {
            j += 1;
        }
        let letters = chars[j..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let name = chars[j..]
            .iter()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
            .count();
        let after = chars[j + name..].iter().find(|c| !c.is_whitespace());
        let call = name > 0 && after == Some(&'(');
        (letters > MAX_COLUMN_LETTERS || call, j + name)
    };
    let (mut in_text, mut in_sheet) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        match ch {
            '"' if !in_sheet => in_text = !in_text,
            '\'' if !in_text => in_sheet = !in_sheet,
            '!' if !in_text && !in_sheet => {
                let (refused, mut end) = part(i);
                if refused {
                    return true;
                }
                if chars.get(end) == Some(&':') {
                    let (refused, next) = part(end + 1);
                    if refused {
                        return true;
                    }
                    end = next;
                }
                i = end;
            }
            _ => {}
        }
    }
    false
}

thread_local! {
    /// Set while [`parse_guarded`] runs on this thread: the panic hook stays quiet.
    static GUARDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Panics [`parse_guarded`] caught since the last [`take_caught_panics`], and where the
    /// first one happened.
    static CAUGHT: std::cell::RefCell<(usize, Option<String>)> =
        const { std::cell::RefCell::new((0, None)) };
}

/// Wrap the process panic hook once: a panic inside [`parse_guarded`] is counted, not printed
/// (a workbook with many panicking cells logged one stderr block per panic); any other panic
/// goes to the previous hook unchanged.
fn install_quiet_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if GUARDED.with(|g| g.get()) {
                CAUGHT.with(|c| {
                    let mut c = c.borrow_mut();
                    c.0 += 1;
                    if c.1.is_none() {
                        c.1 = info
                            .location()
                            .map(|l| format!("{}:{}", l.file(), l.line()));
                    }
                });
                return;
            }
            previous(info)
        }));
    });
}

/// Run one IronCalc call; a panic inside IronCalc comes back as `Err(())`, counted for
/// [`take_caught_panics`] instead of printed.
pub(crate) fn parse_guarded<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    install_quiet_hook();
    let outer = GUARDED.with(|g| g.replace(true));
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| ());
    GUARDED.with(|g| g.set(outer));
    out
}

/// Panics caught on this thread since the last call, and where the first one happened.
pub(crate) fn take_caught_panics() -> (usize, Option<String>) {
    CAUGHT.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// Parse `formula` (without its `=`) and walk the tree.
fn check_parsed(
    formula: &str,
    explicit: bool,
    ctx: &Context<'_>,
    read: impl FnOnce(&ironcalc_base::expressions::parser::Node, i32, i32),
) -> (Verdict, Vec<crate::sheet::cost::Call>) {
    use ironcalc_base::expressions::parser::{new_parser_english, Node};
    use ironcalc_base::expressions::types::CellReferenceRC;

    let mut parser = new_parser_english(ctx.sheets.to_vec(), vec![], Default::default());
    let at = CellReferenceRC {
        sheet: ctx
            .sheets
            .get(ctx.sheet as usize)
            .cloned()
            .unwrap_or_default(),
        row: ctx.row as i32 + 1,
        column: ctx.col as i32 + 1,
    };
    let Ok(mut node) = parse_guarded(|| parser.parse(formula, &at)) else {
        return (Verdict::Unreadable, Vec::new());
    };
    if matches!(node, Node::ParseErrorKind { .. }) {
        let Ok(retry) = parse_guarded(|| parser.parse(&format!("{formula})"), &at)) else {
            return (Verdict::Unreadable, Vec::new());
        };
        if !matches!(retry, Node::ParseErrorKind { .. }) {
            node = retry;
        }
    }
    if matches!(node, Node::ParseErrorKind { .. }) {
        // `=`: IronCalc would show #ERROR!; refuse with a sentence. `+`/`-`: IronCalc reads the
        // same failure as a number or text (`-1,234`), never as a call.
        let verdict = if explicit {
            Verdict::Unreadable
        } else {
            Verdict::Allowed
        };
        return (verdict, Vec::new());
    }
    let hidden_index = ctx.sheets.len().saturating_sub(1) as u32;
    let mut walk = Walk {
        at: &at,
        hidden_index,
        cells: 0,
    };
    match walk.node(&node) {
        Err(v) => (v, Vec::new()),
        Ok(()) => {
            // The inverse-shape refusal is the cell's result only (the root or a `&` chain, as
            // for TEXT's fraction sentence); the engine answers #NUM! for a call inside another
            // function, so IFERROR and IF see the error and go on.
            if let Some(verdict) = inverse_shape_verdict_at_result(&node) {
                return (verdict, Vec::new());
            }
            if walk.cells > MAX_RANGE_CELLS {
                return (Verdict::RangeTooLarge, Vec::new());
            }
            let mut calls = Vec::new();
            crate::sheet::cost::collect(&node, at.row, at.column, &mut calls);
            read(&node, at.row, at.column);
            (Verdict::Allowed, calls)
        }
    }
}

struct Walk<'a> {
    at: &'a ironcalc_base::expressions::types::CellReferenceRC,
    hidden_index: u32,
    cells: u64,
}

use crate::sheet::cost::bare_upper;

impl Walk<'_> {
    fn abs(&self, v: i32, absolute: bool, base: i32) -> i64 {
        i64::from(if absolute { v } else { v + base })
    }

    fn sheet(&self, name: &Option<String>, index: Option<u32>) -> Result<(), Verdict> {
        if name.as_deref().is_some_and(hidden) || index == Some(self.hidden_index) {
            return Err(Verdict::HiddenRef);
        }
        Ok(())
    }

    fn area(&mut self, r1: i64, c1: i64, r2: i64, c2: i64) {
        let rows = (r2 - r1).unsigned_abs() + 1;
        let cols = (c2 - c1).unsigned_abs() + 1;
        self.cells = self.cells.saturating_add(rows.saturating_mul(cols));
    }

    fn all(&mut self, nodes: &[ironcalc_base::expressions::parser::Node]) -> Result<(), Verdict> {
        nodes.iter().try_for_each(|n| self.node(n))
    }

    fn node(&mut self, node: &ironcalc_base::expressions::parser::Node) -> Result<(), Verdict> {
        use ironcalc_base::expressions::parser::Node;
        let (row, col) = (self.at.row, self.at.column);
        match node {
            Node::BooleanKind(_)
            | Node::NumberKind(_)
            | Node::StringKind(_)
            | Node::ErrorKind(_)
            | Node::EmptyArgKind
            | Node::DefinedNameKind(_)
            | Node::TableNameKind(_)
            | Node::NamedVariableKind { .. } => Ok(()),
            Node::ArrayKind(_) => Ok(()),
            Node::ReferenceKind {
                sheet_name,
                sheet_index,
                ..
            } => self.sheet(sheet_name, Some(*sheet_index)),
            Node::WrongReferenceKind { sheet_name, .. }
            | Node::WrongRangeKind { sheet_name, .. } => self.sheet(sheet_name, None),
            Node::RangeKind {
                sheet_name,
                sheet_index,
                absolute_row1,
                absolute_column1,
                row1,
                column1,
                absolute_row2,
                absolute_column2,
                row2,
                column2,
            } => {
                self.sheet(sheet_name, Some(*sheet_index))?;
                let r1 = self.abs(*row1, *absolute_row1, row);
                let c1 = self.abs(*column1, *absolute_column1, col);
                let r2 = self.abs(*row2, *absolute_row2, row);
                let c2 = self.abs(*column2, *absolute_column2, col);
                self.area(r1, c1, r2, c2);
                Ok(())
            }
            Node::OpRangeKind { left, right } => {
                self.node(left)?;
                self.node(right)?;
                match (left.as_ref(), right.as_ref()) {
                    (
                        Node::ReferenceKind {
                            absolute_row: ar1,
                            absolute_column: ac1,
                            row: r1,
                            column: c1,
                            ..
                        },
                        Node::ReferenceKind {
                            absolute_row: ar2,
                            absolute_column: ac2,
                            row: r2,
                            column: c2,
                            ..
                        },
                    ) => {
                        let (r1, c1) = (self.abs(*r1, *ar1, row), self.abs(*c1, *ac1, col));
                        let (r2, c2) = (self.abs(*r2, *ar2, row), self.abs(*c2, *ac2, col));
                        self.area(r1, c1, r2, c2);
                        Ok(())
                    }
                    _ => Err(Verdict::DynamicRange),
                }
            }
            Node::OpConcatenateKind { left, right }
            | Node::OpSumKind { left, right, .. }
            | Node::OpProductKind { left, right, .. }
            | Node::OpPowerKind { left, right }
            | Node::CompareKind { left, right, .. } => {
                self.node(left)?;
                self.node(right)
            }
            Node::UnaryKind { right, .. } => self.node(right),
            Node::ImplicitIntersection { child, .. } | Node::SpillRangeOperator { child } => {
                self.node(child)
            }
            Node::FunctionKind { kind, args } => {
                let lang = ironcalc_base::language::get_default_language();
                let name = kind.to_localized_name(lang);
                if !is_supported(&name) {
                    return Err(Verdict::Unsupported(bare_upper(&name)));
                }
                if let Some(note) = argument_shape(&name, args, (row, col)) {
                    return Err(Verdict::ArgumentShape { note });
                }
                self.all(args)
            }
            Node::NamedFunctionKind { name, .. } => Err(Verdict::Unsupported(bare_upper(name))),
            Node::LambdaDefKind { .. } | Node::LambdaCallKind { .. } => {
                Err(Verdict::Unsupported("LAMBDA".into()))
            }
            Node::ParseErrorKind { .. } => Err(Verdict::Unreadable),
        }
    }
}

const NPV_NOTE: &str =
    "NPV here takes numbers, cells and ranges; TRUE, text and functions inside NPV are not supported yet";
const XNPV_NOTE: &str = "XNPV needs at least two cash flows in a range such as A1:A5";
const ROWS_NOTE: &str =
    "ROWS takes a range, a cell or an array; a typed value is not supported yet";
const COLUMNS_NOTE: &str =
    "COLUMNS takes a range, a cell or an array; a typed value is not supported yet";
const XLOOKUP_NOTE: &str = "XLOOKUP looks up one value in a range such as A1:A5 and returns from a range; a typed array such as {1,2,3} or a typed value in place of a range is not supported yet";
const MINA_MAXA_NOTE: &str = "MINA and MAXA here take ranges such as A1:A5, numbers and typed values; a single cell such as A1 is not supported yet";
pub(crate) const TEXT_FRACTION_NOTE: &str =
    "TEXT does not support fraction formats such as \"# ?/?\" yet; use a decimal format such as \"0.00\"";
/// The sentence of a GAMMA.INV / CHISQ.INV call whose typed shape is past the solver's cap.
pub(crate) const INVERSE_SHAPE_NOTE: &str =
    "GAMMA.INV and CHISQ.INV here solve a shape up to 1,000,000 (degrees of freedom up to 2,000,000); use a smaller value";

/// The largest shape the inverse-gamma solver takes (`GAMMA_INVERSE_MAX_SHAPE` in
/// third_party/ironcalc_base gamma.rs; df / 2 for the CHISQ.INV family).
const INVERSE_SHAPE_CAP: f64 = 1e6;

/// The refusal for GAMMA.INV / GAMMAINV / CHISQ.INV / CHISQ.INV.RT / CHIINV with a typed shape
/// over the solver's cap: the engine answers #NUM! at once with no sentence. A typed probability
/// of 0 or 1 is left to the engine, which answers the ends (0) without a search.
fn inverse_shape_verdict(
    name: &str,
    args: &[ironcalc_base::expressions::parser::Node],
) -> Option<Verdict> {
    use ironcalc_base::expressions::parser::Node;
    let half = match name {
        "GAMMA.INV" | "GAMMAINV" => false,
        "CHISQ.INV" | "CHISQ.INV.RT" | "CHIINV" => true,
        _ => return None,
    };
    if let Some(Node::NumberKind(p)) = args.first() {
        if *p == 0.0 || *p == 1.0 {
            return None;
        }
    }
    let shape = match args.get(1) {
        Some(Node::NumberKind(v)) => *v,
        _ => return None,
    };
    let shape = if half { shape.trunc() / 2.0 } else { shape };
    (shape > INVERSE_SHAPE_CAP).then_some(Verdict::InverseShape {
        note: INVERSE_SHAPE_NOTE,
    })
}

/// [`inverse_shape_verdict`] for a call that is the cell's result: the formula's root or an
/// operand of a `&` chain (the same rule as TEXT's fraction sentence,
/// [`text_format_refs`]). Inside another function the engine's #NUM! flows through IFERROR, IF
/// and the rest, as in Excel.
fn inverse_shape_verdict_at_result(
    node: &ironcalc_base::expressions::parser::Node,
) -> Option<Verdict> {
    use ironcalc_base::expressions::parser::Node;
    match node {
        Node::FunctionKind { kind, args } => {
            let lang = ironcalc_base::language::get_default_language();
            inverse_shape_verdict(&kind.to_localized_name(lang), args)
        }
        Node::OpConcatenateKind { left, right } => {
            inverse_shape_verdict_at_result(left).or_else(|| inverse_shape_verdict_at_result(right))
        }
        _ => None,
    }
}

/// The sentence for a call whose argument shape IronCalc 0.9.1 evaluates differently from
/// Microsoft's documented result; `None` when the shape is safe. Checked before evaluation, on
/// the formula as typed, so it holds for every cell, edit and nested call (import stores values).
///
/// - NPV ignores a typed TRUE, text or array value, and a function's non-number result; Excel
///   counts typed logical values and number text. A value must be a number, a cell, a range or
///   arithmetic (which always yields a number or an error); in cells IronCalc ignores logical
///   values and text like Excel.
/// - XNPV answers the one value for a single cash flow; Microsoft requires a positive and a
///   negative value. Values must be a range of at least two cells or an array of at least two.
/// - ROWS and COLUMNS count a typed value ("abc", TRUE, 5, text joined with &, a comparison or
///   arithmetic) as one row and one column; Excel takes an array or a reference and answers
///   #VALUE!. A function argument is left alone (INDEX and the like return references).
/// - XLOOKUP reads only ranges: a typed array or value as the lookup or return array answers #N/A
///   or #VALUE!, and an array lookup value answers #N/A (Excel returns the matches). A function
///   argument is left alone (INDEX, OFFSET and the like return references).
/// - MINA and MAXA with a single cell such as `A1` as an argument: IronCalc skips TRUE and text in
///   it, where Microsoft's MAXA page counts TRUE as 1 and text as 0 (`=MAXA(A1,A2)` with A1 TRUE
///   and A2 0.5 answered 0.5). Ranges, including `A1:A1`, typed values and functions such as INDEX
///   are read like Excel and left alone.
/// - TEXT with a typed fraction format (`# ?/?`, `0/4`): IronCalc has no fraction formats
///   (Excel answers ` 1/2` for 0.5). A format read from a cell cannot be seen here; IronCalc
///   answers #VALUE! for it (EGRET_PATCHES.md fraction-format).
///
/// `at` is the formula cell's (row, column) as IronCalc counts them, for relative range corners.
pub fn argument_shape(
    name: &str,
    args: &[ironcalc_base::expressions::parser::Node],
    at: (i32, i32),
) -> Option<&'static str> {
    use ironcalc_base::expressions::parser::Node;
    match name {
        "NPV" => args
            .iter()
            .skip(1)
            .any(|a| {
                !matches!(
                    a,
                    Node::NumberKind(_)
                        | Node::ReferenceKind { .. }
                        | Node::RangeKind { .. }
                        | Node::OpRangeKind { .. }
                        | Node::OpSumKind { .. }
                        | Node::OpProductKind { .. }
                        | Node::OpPowerKind { .. }
                        | Node::UnaryKind { .. }
                )
            })
            .then_some(NPV_NOTE),
        "XNPV" => {
            let two_or_more = match args.get(1) {
                Some(Node::RangeKind {
                    row1,
                    column1,
                    row2,
                    column2,
                    absolute_row1,
                    absolute_row2,
                    absolute_column1,
                    absolute_column2,
                    ..
                }) => {
                    let abs = |v: &i32, absolute: &bool, base: i32| {
                        i64::from(*v) + if *absolute { 0 } else { i64::from(base) }
                    };
                    let rows = abs(row1, absolute_row1, at.0) != abs(row2, absolute_row2, at.0);
                    let cols = abs(column1, absolute_column1, at.1)
                        != abs(column2, absolute_column2, at.1);
                    rows || cols
                }
                Some(Node::ArrayKind(rows)) => rows.iter().map(Vec::len).sum::<usize>() >= 2,
                _ => false,
            };
            (!two_or_more).then_some(XNPV_NOTE)
        }
        "ROWS" | "COLUMNS" => matches!(
            args.first(),
            Some(
                Node::BooleanKind(_)
                    | Node::NumberKind(_)
                    | Node::StringKind(_)
                    | Node::OpConcatenateKind { .. }
                    | Node::CompareKind { .. }
                    | Node::OpSumKind { .. }
                    | Node::OpProductKind { .. }
                    | Node::OpPowerKind { .. }
                    | Node::UnaryKind { .. }
            )
        )
        .then_some(if name == "ROWS" {
            ROWS_NOTE
        } else {
            COLUMNS_NOTE
        }),
        "XLOOKUP" => {
            let typed = |a: Option<&Node>| {
                matches!(
                    a,
                    Some(
                        Node::ArrayKind(_)
                            | Node::BooleanKind(_)
                            | Node::NumberKind(_)
                            | Node::StringKind(_)
                            | Node::OpConcatenateKind { .. }
                            | Node::CompareKind { .. }
                            | Node::OpSumKind { .. }
                            | Node::OpProductKind { .. }
                            | Node::OpPowerKind { .. }
                            | Node::UnaryKind { .. }
                    )
                )
            };
            let array_value = matches!(args.first(), Some(Node::ArrayKind(_)));
            (array_value || typed(args.get(1)) || typed(args.get(2))).then_some(XLOOKUP_NOTE)
        }
        // Refused here rather than changed in third_party (that fix is not approved yet).
        "MINA" | "MAXA" => args
            .iter()
            .any(|a| matches!(a, Node::ReferenceKind { .. }))
            .then_some(MINA_MAXA_NOTE),
        "TEXT" => match args.get(1) {
            // IronCalc's lexer keeps a typed `""` doubled inside the string node.
            Some(Node::StringKind(format)) => {
                is_fraction_format(&format.replace("\"\"", "\"")).then_some(TEXT_FRACTION_NOTE)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The cells (`(sheet index, 0-based row, 0-based column)`) whose text a TEXT call in `input`
/// reads as its format when that argument is a reference rather than a typed string. A typed
/// format is checked before evaluation; a referenced cell can change later, so the model reads
/// these again when the cell answers #VALUE!. Only a TEXT that is the formula's root or an
/// operand of a `&` chain counts: a TEXT inside another function's argument does not own the
/// cell's #VALUE!, so another failing call there keeps its own sentence.
pub(crate) fn text_format_refs(input: &str, ctx: &Context<'_>) -> Vec<(u32, u32, u32)> {
    use ironcalc_base::expressions::parser::{new_parser_english, Node};
    use ironcalc_base::expressions::types::CellReferenceRC;
    let Some((formula, _)) = formula_of(input) else {
        return Vec::new();
    };
    if !formula.to_ascii_uppercase().contains("TEXT") {
        return Vec::new();
    }
    let mut parser = new_parser_english(ctx.sheets.to_vec(), vec![], Default::default());
    let at = CellReferenceRC {
        sheet: ctx
            .sheets
            .get(ctx.sheet as usize)
            .cloned()
            .unwrap_or_default(),
        row: ctx.row as i32 + 1,
        column: ctx.col as i32 + 1,
    };
    let Ok(mut node) = parse_guarded(|| parser.parse(formula, &at)) else {
        return Vec::new();
    };
    if matches!(node, Node::ParseErrorKind { .. }) {
        let Ok(retry) = parse_guarded(|| parser.parse(&format!("{formula})"), &at)) else {
            return Vec::new();
        };
        if !matches!(retry, Node::ParseErrorKind { .. }) {
            node = retry;
        }
    }
    let lang = ironcalc_base::language::get_default_language();
    let mut out = Vec::new();
    collect_text_format_refs(&node, &at, lang, &mut out);
    out
}

fn collect_text_format_refs(
    node: &ironcalc_base::expressions::parser::Node,
    at: &ironcalc_base::expressions::types::CellReferenceRC,
    lang: &ironcalc_base::language::Language,
    out: &mut Vec<(u32, u32, u32)>,
) {
    use ironcalc_base::expressions::parser::Node;
    match node {
        Node::FunctionKind { kind, args } => {
            if bare_upper(&kind.to_localized_name(lang)) == "TEXT" {
                if let Some(Node::ReferenceKind {
                    sheet_index,
                    absolute_row,
                    absolute_column,
                    row,
                    column,
                    ..
                }) = args.get(1)
                {
                    let r = i64::from(*row) + if *absolute_row { 0 } else { i64::from(at.row) };
                    let c = i64::from(*column)
                        + if *absolute_column {
                            0
                        } else {
                            i64::from(at.column)
                        };
                    if let (Ok(r), Ok(c)) = (u32::try_from(r - 1), u32::try_from(c - 1)) {
                        out.push((*sheet_index, r, c));
                    }
                }
            }
        }
        Node::OpConcatenateKind { left, right } => {
            collect_text_format_refs(left, at, lang, out);
            collect_text_format_refs(right, at, lang, out);
        }
        _ => {}
    }
}

/// Whether a number format has a fraction section: a `/` with a digit placeholder (`?`, `#`, `0`)
/// or a digit on either side, spaces skipped. Quoted text, `\x` escapes and `[...]` are skipped, so
/// dates (`dd/mm/yyyy`) and literal slashes are not fractions.
pub(crate) fn is_fraction_format(format: &str) -> bool {
    let mut plain = Vec::new();
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                }
                plain.push(' ');
            }
            '\\' => {
                chars.next();
                plain.push(' ');
            }
            '[' => {
                for q in chars.by_ref() {
                    if q == ']' {
                        break;
                    }
                }
            }
            c => plain.push(c),
        }
    }
    let placeholder = |c: Option<&char>| matches!(c, Some('?' | '#' | '0'..='9'));
    plain.iter().enumerate().any(|(i, c)| {
        *c == '/'
            && (placeholder(plain[..i].iter().rev().find(|c| **c != ' '))
                || placeholder(plain[i + 1..].iter().find(|c| **c != ' ')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_both_paths_match_the_spec_list() {
        use egret_sheets_formula::registry::Path;
        let mut want = SHEET_FUNCTIONS.to_vec();
        want.sort_unstable();
        let mut got: Vec<&str> = egret_sheets_formula::registry::all()
            .iter()
            .filter(|d| d.paths.contains(&Path::Data))
            .map(|d| d.name)
            .collect();
        got.sort_unstable();
        assert_eq!(got, want);
        for d in egret_sheets_formula::registry::all() {
            assert!(
                d.paths.contains(&Path::Sheet),
                "{} misses the sheet path",
                d.name
            );
        }
    }

    #[test]
    fn cells_only_functions_pass_the_whitelist() {
        // G6 T1: 64 on both paths plus 74 cells-only; T3a adds 37, T3d 37, T3c 33, T3b 85 and the G6 join 7
        // finance (NPV, IRR, RATE, XNPV, XIRR, PRICE, YIELD) cells-only; the G6 join audit refuses LCM and
        // the G6 QA round PRICE, YIELD, COUPDAYBS, COUPDAYS, COUPNCD and COUPPCD.
        let sheet = egret_sheets_formula::registry::all()
            .iter()
            .filter(|d| is_supported(d.name))
            .count();
        assert_eq!(sheet, 330);
        for name in ["MEDIAN", "median", "_xlfn.XOR", "BITLSHIFT", "PI"] {
            assert!(is_supported(name), "{name}");
        }
        assert!(!is_supported("WEBSERVICE"));
        assert!(!is_supported("STDEV.S"), "refused functions stay closed");
    }

    #[test]
    fn published_list_matches_spec_section_8() {
        assert_eq!(SHEET_FUNCTIONS.len(), 64);
        let mut sorted = SHEET_FUNCTIONS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 64, "no duplicates");
    }

    #[test]
    fn refused_functions_are_unsupported_even_where_ironcalc_knows_them() {
        for (input, name) in [
            ("=WEBSERVICE(\"x\")", "WEBSERVICE"),
            ("=INDIRECT(\"A1\")", "INDIRECT"),
            ("=CELL(\"filename\")", "CELL"),
            ("=FILTER(A:A,B:B)", "FILTER"),
            ("=1+offset(A1,1,1)", "OFFSET"),
            ("=SUM(A1, HYPERLINK(\"u\"))", "HYPERLINK"),
            ("=_xlfn.LET(x,1,x)", "LET"),
        ] {
            assert_eq!(check(input), Verdict::Unsupported(name.into()), "{input}");
        }
        let (sub, m) = check("=INDIRECT(\"A1\")").substitute().unwrap();
        assert_eq!(sub, "=#NAME?");
        assert_eq!(m, "Egret does not support INDIRECT yet");
    }

    #[test]
    fn published_functions_and_plain_inputs_are_allowed() {
        for input in [
            "=SUM(A1:A3)",
            "=sumifs(B:B,A:A,\"x\")",
            "=_xlfn.XLOOKUP(1,A:A,B:B)",
            "=IF(TRUE,1,2)",
            "=Inputs!B2*2",
            "='My tab'!A1",
            "=A1+B1",
            "12",
            "abc",
            "'=INDIRECT(\"A1\")",
            "",
            "=\"INDIRECT(A1)\"",
            "=\"say \"\"CELL(x)\"\"\"",
            "=SUM(A1:A3",
            "=",
        ] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
        // Sheet tabs have no tables, and IronCalc closes at most one parenthesis.
        for input in ["=Sales[Revenue]", "=SUM(1,INDIRECT(\"A1\"", "=1+"] {
            assert_eq!(check(input), Verdict::Unreadable, "{input}");
        }
        assert_eq!(
            Verdict::Unreadable.substitute().unwrap(),
            ("=#ERROR!", "This formula could not be read".to_string())
        );
    }

    #[test]
    fn whitespace_between_a_name_and_its_parenthesis_does_not_bypass_the_list() {
        for sep in [" ", "\t", "\n", "\r\n", "\u{a0}", "  \t "] {
            for input in [
                format!("=INDIRECT{sep}(\"A1\")"),
                format!("=indirect{sep}(\"A1\")"),
                format!("=SUM(1, OFFSET{sep}(A1,1,1))"),
                format!("=IF(TRUE, WEBSERVICE{sep}(\"x\"), 1)"),
                format!("=_xlfn.LET{sep}(x,1,x)"),
            ] {
                assert!(
                    matches!(check(&input), Verdict::Unsupported(_) | Verdict::Unreadable),
                    "{input:?} must not be allowed, got {:?}",
                    check(&input)
                );
            }
        }
    }

    #[test]
    fn plus_and_minus_prefixed_formulas_are_checked_like_ironcalc_reads_them() {
        for input in [
            "+INDIRECT(\"A1\")",
            "-INDIRECT(\"A1\")",
            "+1+OFFSET(A1,1,1)",
            "-__x!A1",
        ] {
            assert_ne!(check(input), Verdict::Allowed, "{input}");
        }
        for input in ["+5", "-5", "-1,234", "+", "-", "-abc", "+SUM(1,2)"] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
    }

    #[test]
    fn refused_functions_nested_in_published_ones_and_unclosed_calls_are_caught() {
        for input in [
            "=SUM(1,IF(TRUE,INDIRECT(\"A1\"),2))",
            "=IFERROR(XLOOKUP(1,A:A,OFFSET(A1,0,0)),0)",
            "=INDIRECT(\"A1\"",
            "=LAMBDA(x,x)(1)",
            "=_xlfn._xlws.FILTER(A:A,B:B)",
            "=_XLFN.LET(x,1,x)",
        ] {
            assert!(
                matches!(check(input), Verdict::Unsupported(_)),
                "{input} -> {:?}",
                check(input)
            );
        }
    }

    #[test]
    fn hidden_sheet_refs_are_caught_in_every_spelling() {
        for input in [
            "=__x!A1",
            "=__X!a1",
            "=SUM(__x!A1:B2)",
            "='__x'!A1",
            "=SUM( __x!A1 )",
            "=INDEX(__x!A:A,1)",
            "=XLOOKUP(1,__x!A:A,__x!B:B)",
            "=SUM(__x!A:A)",
            "=-__x!A1",
            "=__x!$A$1",
        ] {
            assert_eq!(check(input), Verdict::HiddenRef, "{input}");
        }
    }

    #[test]
    fn ranges_over_the_cell_cap_are_refused_as_written() {
        for input in [
            "=SUM(A2:ZZ100000)",
            "=AVERAGE(A:ZZ)",
            "=COUNTA(A:E)",
            "=SUM(1:300)",
            "=SUM(A2:A1048576,B2:B1048576,C2:C1048576,D2:D1048576,E2:E10)",
            "=SUM(ZZ100000:A2)",
            "=-SUM(A2:ZZ100000)",
            "+SUM(A2:ZZ100000)",
        ] {
            assert_eq!(check(input), Verdict::RangeTooLarge, "{input}");
        }
        for input in [
            "=SUM(A:A)",
            "=SUMIFS(D:D,A:A,1,B:B,2,C:C,3)",
            "=SUM(A1:D1048576)",
            "=SUM(A2:J100000)",
            "=VLOOKUP(1,A:B,2,FALSE)",
        ] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
        let (sub, m) = Verdict::RangeTooLarge.substitute().unwrap();
        assert_eq!(sub, "=#VALUE!");
        assert!(m.contains("4,194,304 cells"), "{m}");
    }

    #[test]
    fn relative_ranges_are_sized_from_the_cell_they_sit_in() {
        let sheets = ["S".to_string(), HIDDEN_SHEET.to_string()];
        let at = |row| Context {
            sheets: &sheets,
            sheet: 0,
            row,
            col: 0,
        };
        // Same text, same size wherever it sits; absolute corners included.
        for row in [0, 5000, 99_999] {
            assert_eq!(check_in("=SUM(A1:J400000)", &at(row)), Verdict::Allowed);
            assert_eq!(
                check_in("=SUM($A$1:$ZZ$100000)", &at(row)),
                Verdict::RangeTooLarge
            );
            assert_eq!(
                check_in("=SUM(A1:$E$1048576)", &at(row)),
                Verdict::RangeTooLarge,
                "row {row}"
            );
            assert_eq!(check_in("=SUM(1:5)", &at(row)), Verdict::Allowed);
        }
    }

    #[test]
    fn ranges_with_computed_corners_are_refused() {
        for input in ["=SUM(A1:INDEX(A:A,5))", "=SUM(INDEX(A:A,1):B2)"] {
            assert_eq!(check(input), Verdict::DynamicRange, "{input}");
        }
        assert_eq!(Verdict::DynamicRange.substitute().unwrap().0, "=#VALUE!");
    }

    #[test]
    fn the_hidden_sheet_is_not_addressable() {
        for input in ["=__x!A1", "=SUM(__x!A1:B2)", "='__x'!A1", "=__X!A1+1"] {
            assert_eq!(check(input), Verdict::HiddenRef, "{input}");
        }
        assert_eq!(check("=HiddenRef!A1"), Verdict::Allowed);
        assert_eq!(check("=HIDDEN_SHEET"), Verdict::Allowed);
        assert_eq!(Verdict::HiddenRef.substitute().unwrap().0, "=#REF!");
    }

    /// IronCalc 0.9.1 overflows `column_to_number` on a long letter run after `!` (a panic in
    /// debug builds). Such input is refused before parsing.
    const PANICS_IN_IRONCALC: &[&str] = &[
        "=Sheet1!INDIRECT(\"A1\")",
        "='Sheet1'!INDIRECT(\"A1\")",
        "=Sheet1!$INDIRECT(1)",
        "=Sheet1!ABCDEFGHIJ1",
        "=Sheet1!ABCDEFGHIJ",
        "=Sheet1!AAAAAAAAAAAAAAAAA",
        "=Sheet1!A1:INDIRECT(1)",
        "=A1:Sheet1!INDIRECT(1)",
        "=Sheet1!ZZZZZZZZ:ZZZZZZZZ",
        "=SUM(1, Sheet1!WEBSERVICE(\"x\"))",
        "+Sheet1!INDIRECT(\"A1\")",
        "-Sheet1!INDIRECT(\"A1\")",
    ];

    #[test]
    fn sheet_qualified_calls_and_long_column_letters_are_unreadable_not_a_panic() {
        for input in PANICS_IN_IRONCALC {
            assert_eq!(check(input), Verdict::Unreadable, "{input}");
        }
        for input in ["=Sheet1!SUM (1)", "=Sheet1!abs(1)", "=Sheet1!XFDA1"] {
            assert_eq!(check(input), Verdict::Unreadable, "{input}");
        }
        // Qualified references and text that only looks like one stay allowed.
        for input in [
            "=Sheet1!XFD1",
            "=Sheet1!$A$1+Sheet1!B2",
            "=SUM(Sheet1!A1:B2)",
            "=\"Sheet1!INDIRECT(1)\"",
            "='it''s'!A1",
        ] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
    }

    #[test]
    fn the_pre_check_catches_panicking_input_before_ironcalc_parses_it() {
        for input in PANICS_IN_IRONCALC {
            let (body, _) = formula_of(input).unwrap();
            assert!(qualified_call_or_long_column(body), "{input}");
        }
        for body in [
            "Sheet1!XFD1",
            "SUM(Sheet1!A1:B2)",
            "\"Sheet1!INDIRECT(1)\"",
            "'a!INDIRECT(1)'!A1",
            "INDIRECT(\"A1\")",
            "Sheet1!A1:B2",
            "Sheet1!$A$1:$XFD$9",
            "Sheet1!1:5",
            "A1:INDIRECT(1)",
        ] {
            assert!(!qualified_call_or_long_column(body), "{body}");
        }
    }

    fn one_sheet(sheets: &[String]) -> Context<'_> {
        Context {
            sheets,
            sheet: 0,
            row: 0,
            col: 0,
        }
    }

    #[test]
    fn a_panic_inside_the_parser_is_a_refused_formula() {
        let sheets = ["Sheet1".to_string(), HIDDEN_SHEET.to_string()];
        assert_eq!(parse_guarded(|| -> Verdict { panic!("boom") }), Err(()));
        assert_eq!(parse_guarded(|| Verdict::Allowed), Ok(Verdict::Allowed));
        // Past the pre-check, the backstop still turns a parser panic into Unreadable.
        assert_eq!(
            check_parsed(
                "Sheet1!INDIRECT(\"A1\")",
                true,
                &one_sheet(&sheets),
                |_, _, _| ()
            )
            .0,
            Verdict::Unreadable
        );
    }

    /// The quiet hook is the only place a caught panic is counted and located: without it
    /// `take_caught_panics` stays empty and the model's log cannot say where the panic was.
    #[test]
    fn a_caught_panic_is_counted_with_its_place() {
        let _ = take_caught_panics();
        assert_eq!(parse_guarded(|| -> Verdict { panic!("counted") }), Err(()));
        let (count, first) = take_caught_panics();
        assert_eq!(count, 1);
        let place = first.expect("the panic's file and line");
        assert!(place.contains("whitelist.rs"), "{place}");
        assert_eq!(parse_guarded(|| Verdict::Allowed), Ok(Verdict::Allowed));
        assert_eq!(take_caught_panics(), (0, None));
    }

    /// S3 P-1: the inverse-shape refusal holds for the cell's result only (the formula's root or
    /// a `&` chain, as for TEXT's fraction sentence); inside another function the engine's #NUM!
    /// flows through.
    #[test]
    fn an_inverse_shape_over_the_cap_is_refused_only_at_the_result() {
        for input in [
            "=GAMMA.INV(0.5,2000001,1)",
            "=GAMMAINV(0.5,2000001,1)",
            "=CHISQ.INV(0.5,2000002)",
            "=CHISQ.INV.RT(0.5,2000002)",
            "=CHIINV(0.5,2000002)",
            "=\"x\"&GAMMA.INV(0.5,2000001,1)",
        ] {
            assert_eq!(
                check(input),
                Verdict::InverseShape {
                    note: INVERSE_SHAPE_NOTE
                },
                "{input}"
            );
            let (sub, note) = check(input).substitute().unwrap();
            assert_eq!(sub, "=#NUM!");
            assert_eq!(note, INVERSE_SHAPE_NOTE);
        }
        for input in [
            "=IFERROR(GAMMA.INV(0.5,2000001,1),0)",
            "=IF(FALSE,CHISQ.INV(0.5,2000002),5)",
            "=IFNA(GAMMAINV(0.5,2000001,1),\"x\")",
            "=SUM(CHISQ.INV.RT(0.5,2000002),1)",
            "=UPPER(CHIINV(0.5,2000002))",
            "=GAMMA.INV(0.5,1000000,1)",
        ] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
    }

    /// Shapes the pre-check lets through (no `!`): only the `catch_unwind` in `parse_guarded`
    /// refuses them.
    #[test]
    fn shapes_the_pre_check_lets_through_are_refused_by_the_parse_guard() {
        let sheets = ["Sheet1".to_string(), HIDDEN_SHEET.to_string()];
        for formula in ["A1:INDIRECT(1)", "Z1:ZZZZZZZZZ9"] {
            assert!(
                !qualified_call_or_long_column(formula),
                "{formula}: the pre-check is expected to let this through"
            );
            assert_eq!(
                check_in(&format!("={formula}"), &one_sheet(&sheets)),
                Verdict::Unreadable,
                "{formula}"
            );
        }
    }
}
