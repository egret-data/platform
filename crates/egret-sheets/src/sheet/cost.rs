//! Formula cost before evaluation (G6 T2).
//!
//! [`crate::sheet::model`] evaluates on a worker that stops waiting after
//! [`crate::sheet::EVAL_TIMEOUT`], but IronCalc's thread keeps running. Some IronCalc functions
//! loop once per unit of an argument (`FACT(1E12)`, `WORKDAY(1,1E9)`) or once per cell of a
//! range, so one formula could hold a worker for hours. Every formula's worst case is summed
//! over the whole workbook **before** IronCalc evaluates anything; when the sum passes
//! [`MAX_LOOP_STEPS`], the most costly formulas are refused (`#NUM!` with
//! [`too_costly_sentence`]) until the rest fits.
//!
//! An argument is read as written: a number typed in the formula, or a single-cell reference to
//! a cell holding a typed number. Anything computed counts as the most the function can loop.

use ironcalc_base::expressions::parser::{ArrayNode, Node};
use ironcalc_base::expressions::token::OpUnary;

/// The most weighted loop steps one evaluation may run, for the whole workbook.
///
/// One step is up to 10 ns of release-build time (a FACT loop turn is 0.64 ns, a WORKDAY day
/// 6.4 ns): 50 million steps run in about half a second, under the plan's 2 s ceiling. Each
/// function's weight converts its own loop turn into steps from its measured time.
pub const MAX_LOOP_STEPS: u64 = 50_000_000;

/// The last date serial IronCalc accepts (9999-12-31): no date loop runs further.
pub const MAX_DATE_SERIAL: u64 = 2_958_465;

/// What a function costs when an argument has no bound IronCalc enforces.
pub const UNBOUNDED: u64 = u64::MAX;

/// Turns of IronCalc's coupon walk (`find_pcd_ncd`) when the settlement date is not a valid
/// date: it walks back to chrono's first date, about 1.1 million monthly steps.
const COUPON_WALK_MAX: u64 = 1_100_000;

/// The largest `i32` order the Bessel functions take.
const BESSEL_ORDER_MAX: u64 = i32::MAX as u64;

/// The largest shape the inverse-gamma solver solves for: `GAMMA_INVERSE_MAX_SHAPE` in
/// third_party/ironcalc_base gamma.rs. A larger shape is #NUM! at once, without a loop.
const INVERSE_GAMMA_MAX_SHAPE: f64 = 1e6;

/// One argument as the cost reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    /// A number written in the formula (or read from a cell holding a typed number).
    Number(f64),
    /// A single-cell reference: model sheet index, 0-based row and column. Read through the
    /// resolver of [`check_workbook_with`]; [`worst_case_steps`] counts it as computed.
    Cell(u32, u32, u32),
    /// A range as written: rows and columns (IronCalc walks every cell of most ranges).
    Range(u64, u64),
    /// Anything else: its value is computed, so it counts as the maximum. Holds the cells of the
    /// ranges inside it, which a range-walking function still visits.
    Computed(u64),
    /// An omitted argument (`f(1,,2)`) or one past the end.
    Missing,
}

/// One call to a weighted function.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// Upper case, without `_xlfn.`.
    pub name: String,
    pub args: Vec<Arg>,
}

/// The weighted calls of one formula cell.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFormula {
    /// Model sheet index, 0-based row and column.
    pub cell: (u32, u32, u32),
    pub calls: Vec<Call>,
}

/// The formulas refused because the workbook would pass [`MAX_LOOP_STEPS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostError {
    /// Each refused cell with the name of its most costly function.
    pub refused: Vec<((u32, u32, u32), String)>,
    /// The workbook's cost before any refusal (saturating).
    pub total: u64,
}

/// The sentence of a refused cell.
pub fn too_costly_sentence(name: &str) -> String {
    format!("{name} would take too long here; use a smaller range or fewer copies")
}

/// Whether `name` (upper case, no prefix) has a weight: calls to the others cost nothing here.
pub fn is_weighted(name: &str) -> bool {
    weight_of(name).is_some()
}

/// How a function's loop turns grow with its arguments.
#[derive(Debug, Clone, Copy)]
enum Shape {
    /// `FACT(x)`: x turns.
    Count(usize),
    /// `FACTDOUBLE(x)`: x / 2 turns.
    HalfCount(usize),
    /// `COMBIN(n, k)`: k turns, at most n.
    Combin,
    /// `WORKDAY(start, days, …, holidays at index)`: a day a turn up to the last date, plus
    /// every holiday cell.
    Workday { holidays: usize },
    /// `NETWORKDAYS(start, end, …, holidays at index)`: one turn per day between, plus holidays.
    Networkdays { holidays: usize },
    /// `BESSEL*(x, n)`: up to 3·n turns (BESSELJ's downward recurrence starts above n).
    Bessel,
    /// A fixed number of turns.
    Fixed(u64),
    /// Turns per cell of every argument (IRR's 350 solver passes over the values).
    PerCell(u64),
    /// `VDB(…, start, end)`: trunc(start) + trunc(end) turns.
    Vdb,
    /// `BASE(number, radix, min_length)`: min_length padding turns.
    Base,
    /// `MULTINOMIAL(values…)`: 2·Σ values turns.
    Multinomial,
    /// Bond functions: coupons between settlement (0) and maturity (1), times this many passes.
    Coupons(u64),
    /// `D*(database, field, criteria)`: rows × (criteria columns × database columns + criteria
    /// cells), as `db_row_matches_criteria` re-reads the headers for every row.
    Database,
    /// `GAMMA.INV` / `CHISQ.INV` and their aliases: the search brackets within a factor of two
    /// and bisects at most 200 times, each incomplete-gamma call costing about sqrt(shape).
    InverseGamma { shape: usize, half: bool },
}

/// A function's loop shape and the steps one of its turns costs. One step is up to 10 ns of
/// release-build time, so [`MAX_LOOP_STEPS`] is about half a second (the plan's ceiling is 2 s);
/// each weight is ceil(ns per turn / 10).
///
/// Measured on 2026-12-25 (IronCalc 0.9.1, release build, one evaluation of the formula shown,
/// ns per turn as counted here; `measure_loop_costs` in `tests/g6_function_guards.rs` reruns
/// them in a test build).
fn weight_of(name: &str) -> Option<(Shape, u64)> {
    use Shape::*;
    Some(match name {
        // Published by T1.
        "FACT" => (Count(0), 1),           // FACT(1E7): 0.64 ns
        "FACTDOUBLE" => (HalfCount(0), 1), // FACTDOUBLE(2E7): 0.62 ns
        "COMBIN" => (Combin, 1),           // COMBIN(1E7,1E7): 0.78 ns
        "COMBINA" => (Count(1), 1),        // COMBINA(1,1E7): 0.77 ns
        // T3 batches (pending): weighted now so publishing them needs no new guard.
        "WORKDAY" => (Workday { holidays: 2 }, 1), // WORKDAY(1,1E9): 6.40 ns a day
        "WORKDAY.INTL" => (Workday { holidays: 3 }, 1), // WORKDAY.INTL(1,1E9,1): 5.46 ns
        "NETWORKDAYS" => (Networkdays { holidays: 2 }, 2), // NETWORKDAYS(1,2958465): 12.72 ns
        "NETWORKDAYS.INTL" => (Networkdays { holidays: 3 }, 2), // …INTL(1,2958465,1): 13.74 ns
        // BESSELI(1,1E6) 2.44, BESSELJ(2E6,1E6) 1.19, BESSELK(1,1E7) 1.17, BESSELY(2E7,1E7) 1.19
        "BESSELI" | "BESSELJ" | "BESSELK" | "BESSELY" => (Bessel, 1),
        // statrs `beta_reg` stops after 140 turns; BINOM.INV bisects 64 times over it.
        // BINOM.DIST(5E5,1E6,0.5,TRUE): 17.4 µs in all = 124.6 ns per counted turn.
        "BINOM.DIST" | "BINOMDIST" | "NEGBINOM.DIST" | "NEGBINOMDIST" => (Fixed(140), 13),
        "BINOM.DIST.RANGE" => (Fixed(280), 13),
        // BINOM.INV(1E15,0.5,0.5): 28 µs = 3.15 ns per counted turn.
        "BINOM.INV" | "CRITBINOM" => (Fixed(64 * 140), 1),
        // The cumulative form folds sample_s + 1 terms: HYPGEOM.DIST(1E6,2E6,2E6,4E6,TRUE)
        // 90.05 ns.
        "HYPGEOM.DIST" => (Count(0), 9),
        // IRR(A1:A10000) of cash flows: 3,502 ns a cell = 10.0 ns per counted pass and cell.
        "IRR" => (PerCell(350), 2),
        // XIRR(…, -0.99), the slowest guess tried: 790 ns a cell = 1.75 ns per counted turn.
        "XIRR" => (PerCell(450), 1),
        "MIRR" => (PerCell(1), 1),
        // RATE(1E6,-1,100): 8.3 µs = 166 ns per counted turn.
        "RATE" => (Fixed(50), 17),
        // GAMMA.INV(0.5,1E6,1) 0.5 ms and CHISQ.INV(0.5,2E6) 0.5 ms: 60 * sqrt(shape) + 5,000
        // turns of 10 ns (shape is alpha for GAMMA.INV, df / 2 for the CHISQ.INV family).
        "GAMMA.INV" | "GAMMAINV" => (
            InverseGamma {
                shape: 1,
                half: false,
            },
            1,
        ),
        "CHISQ.INV" | "CHISQ.INV.RT" | "CHIINV" => (
            InverseGamma {
                shape: 1,
                half: true,
            },
            1,
        ),
        // VDB(1,0,1E7,0,1E7): 5.93 ns.
        "VDB" => (Vdb, 1),
        // G6 T3c: a turn per period. DB(1,0,1E7,1E7) 1.53 ns; AMORDEGRC(1E9,39679,39813,0,1E7,1E-9,1)
        // 1.22 ns; AMORLINC(…) 1.33 ns.
        "DB" => (Count(3), 1),
        "AMORDEGRC" | "AMORLINC" => (Count(4), 1),
        // SUMPRODUCT(A1:A1000000) of blanks: 138.6 ns a cell (98.6 filled).
        "SUMPRODUCT" => (PerCell(1), 14),
        // DSUM(A1:B100000,1,C1:C2): 65.5 ns per counted turn.
        "DAVERAGE" | "DCOUNT" | "DCOUNTA" | "DGET" | "DMAX" | "DMIN" | "DPRODUCT" | "DSTDEV"
        | "DSTDEVP" | "DSUM" | "DVAR" | "DVARP" => (Database, 7),
        // Coupon walks from 2000-01-01 to serial 2,900,000: COUPNUM 3.27 (one pass counted as
        // two here: 1.6), COUPDAYS 3.29, COUPDAYBS 1.72 ns.
        "COUPDAYBS" | "COUPDAYS" | "COUPDAYSNC" | "COUPNCD" | "COUPNUM" | "COUPPCD" => {
            (Coupons(2), 1)
        }
        // PRICE 3.76 (basis 1), ODDFPRICE 1.38 ns.
        "PRICE" | "ODDFPRICE" => (Coupons(4), 1),
        // DURATION 4.30, ODDLPRICE 3.49 ns.
        "DURATION" | "MDURATION" | "ODDLPRICE" => (Coupons(2), 1),
        "ODDLYIELD" => (Coupons(1), 1),
        // Up to 100 + 100 + 100 Newton and 200 + 200 bisection prices of 4 passes each. The
        // measured call converged early (YIELD basis 1: 17 ms, 0.06 ns per counted turn): the
        // count is the code's iteration cap, not a typical run.
        "YIELD" | "ODDFYIELD" => (Coupons(700 * 4), 1),
        // BASE(1,2,1E7): 0.74 ns.
        "BASE" => (Base, 1),
        // MULTINOMIAL(5E6): 2.41 ns.
        "MULTINOMIAL" => (Multinomial, 1),
        _ => return None,
    })
}

/// Steps per holiday cell of the WORKDAY / NETWORKDAYS families: WORKDAY(1,1,A1:A1000000)
/// took 116.2 ns a cell (`get_holiday_set` reads every cell of the range).
const HOLIDAY_CELL_STEPS: u64 = 12;

/// Turns of a loop that counts up to `x` (floored, sign ignored); not finite = unbounded.
fn turns(x: f64) -> u64 {
    if !x.is_finite() {
        return UNBOUNDED;
    }
    let x = x.abs().floor();
    if x >= 1.8e19 {
        UNBOUNDED
    } else {
        x as u64
    }
}

fn num(args: &[Arg], i: usize) -> Option<f64> {
    match args.get(i) {
        Some(Arg::Number(n)) => Some(*n),
        Some(Arg::Missing) | None => Some(0.0),
        _ => None,
    }
}

/// Cells an argument makes IronCalc visit.
fn cells_of(a: &Arg) -> u64 {
    match a {
        Arg::Range(r, c) => r.saturating_mul(*c),
        Arg::Computed(n) => *n,
        Arg::Number(_) | Arg::Cell(..) => 1,
        Arg::Missing => 0,
    }
}

fn holiday_cells(args: &[Arg], i: usize) -> u64 {
    args.get(i).map(cells_of).unwrap_or(0)
}

/// The worst number of steps one call runs. A [`Arg::Cell`] counts as computed here; resolve it
/// first (as [`check_workbook_with`] does) to read a typed number.
pub fn worst_case_steps(name: &str, args: &[Arg]) -> u64 {
    let Some((shape, weight)) = weight_of(name) else {
        return 0;
    };
    let turns = match shape {
        Shape::Count(i) => num(args, i).map(turns).unwrap_or(UNBOUNDED),
        Shape::HalfCount(i) => num(args, i).map(|x| turns(x) / 2).unwrap_or(UNBOUNDED),
        Shape::Combin => match (num(args, 0), num(args, 1)) {
            (Some(n), Some(k)) if k > n || n < 0.0 || k < 0.0 => 0,
            (_, Some(k)) => turns(k),
            (Some(n), None) => turns(n),
            (None, None) => UNBOUNDED,
        },
        Shape::Workday { holidays } => {
            let h = holiday_cells(args, holidays);
            let days = match num(args, 1) {
                // A weekend mask can leave one working day a week; each holiday skips one more.
                Some(d) => turns(d)
                    .saturating_mul(7)
                    .saturating_add(7)
                    .saturating_add(h),
                None => MAX_DATE_SERIAL,
            };
            return days
                .min(MAX_DATE_SERIAL)
                .saturating_mul(weight)
                .saturating_add(h.saturating_mul(HOLIDAY_CELL_STEPS));
        }
        Shape::Networkdays { holidays } => {
            let span = match (num(args, 0), num(args, 1)) {
                (Some(s), Some(e)) => turns(e - s).saturating_add(1),
                _ => MAX_DATE_SERIAL,
            };
            return span
                .min(MAX_DATE_SERIAL)
                .saturating_mul(weight)
                .saturating_add(holiday_cells(args, holidays).saturating_mul(HOLIDAY_CELL_STEPS));
        }
        Shape::Bessel => num(args, 1)
            .map(turns)
            .unwrap_or(BESSEL_ORDER_MAX)
            .min(BESSEL_ORDER_MAX)
            .saturating_mul(3),
        Shape::Fixed(n) => n,
        Shape::PerCell(n) => args
            .iter()
            .map(cells_of)
            .fold(0u64, u64::saturating_add)
            .saturating_mul(n),
        Shape::Vdb => match (num(args, 3), num(args, 4)) {
            (Some(s), Some(e)) => turns(s).saturating_add(turns(e)),
            _ => UNBOUNDED,
        },
        Shape::Base => num(args, 2)
            .map(|m| turns(m).saturating_add(64))
            .unwrap_or(UNBOUNDED),
        Shape::Multinomial => args.iter().fold(0u64, |acc, a| match a {
            Arg::Number(n) => acc.saturating_add(turns(*n).saturating_mul(2)),
            Arg::Missing => acc,
            _ => UNBOUNDED,
        }),
        Shape::Coupons(passes) => {
            let n = match (num(args, 0), num(args, 1)) {
                // At most 12 coupons a year (IronCalc walks monthly), plus both ends.
                (Some(s), Some(m)) if s >= 1.0 => (turns(m - s) / 365 + 1)
                    .saturating_mul(12)
                    .saturating_add(2),
                _ => COUPON_WALK_MAX,
            };
            n.min(COUPON_WALK_MAX).saturating_mul(passes)
        }
        Shape::Database => {
            let (rows, cols) = match args.first() {
                Some(Arg::Range(r, c)) => (*r, *c),
                Some(a) => (cells_of(a), 1),
                None => (0, 0),
            };
            let (crows, ccols) = match args.get(2) {
                Some(Arg::Range(r, c)) => (*r, *c),
                Some(a) => (cells_of(a), cells_of(a)),
                None => (0, 0),
            };
            let per_row = ccols
                .saturating_mul(cols)
                .saturating_add(crows.saturating_mul(ccols));
            rows.saturating_mul(per_row.max(1))
        }
        Shape::InverseGamma { shape, half } => {
            // The two ends and an invalid probability leave the search at once; so do a shape
            // that is not positive and one above the cap that gamma_inverse refuses.
            let p = match args.first() {
                Some(Arg::Number(p)) => Some(*p),
                Some(Arg::Missing) | None => Some(0.0),
                _ => None,
            };
            if p.is_some_and(|p| p.is_nan() || p <= 0.0 || p >= 1.0) {
                return 0;
            }
            let shape = match num(args, shape) {
                Some(v) => {
                    let s = if half { v.trunc() / 2.0 } else { v };
                    if s <= 0.0 || s.is_nan() || s > INVERSE_GAMMA_MAX_SHAPE {
                        return 0;
                    }
                    s
                }
                None => INVERSE_GAMMA_MAX_SHAPE,
            };
            (60.0 * shape.sqrt() + 5000.0).floor() as u64
        }
    };
    turns.saturating_mul(weight)
}

/// The weighted calls of one formula `input` on a one-sheet workbook at A1 (tests and tools).
/// `None`: not a formula, or not readable.
pub fn parse(input: &str) -> Option<ParsedFormula> {
    use ironcalc_base::expressions::parser::new_parser_english;
    use ironcalc_base::expressions::types::CellReferenceRC;
    let body = input.strip_prefix('=')?;
    let sheets = vec!["Sheet1".to_string()];
    let mut parser = new_parser_english(sheets, vec![], Default::default());
    let at = CellReferenceRC {
        sheet: "Sheet1".into(),
        row: 1,
        column: 1,
    };
    let node = crate::sheet::whitelist::parse_guarded(|| parser.parse(body, &at)).ok()?;
    if matches!(node, Node::ParseErrorKind { .. }) {
        return None;
    }
    let mut calls = Vec::new();
    collect(&node, 1, 1, &mut calls);
    Some(ParsedFormula {
        cell: (0, 0, 0),
        calls,
    })
}

/// A function name upper case, without `_xlfn.` / `_xlws.`.
pub(crate) fn bare_upper(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    upper
        .strip_prefix("_XLFN._XLWS.")
        .or_else(|| upper.strip_prefix("_XLFN."))
        .or_else(|| upper.strip_prefix("_XLWS."))
        .unwrap_or(&upper)
        .to_string()
}

/// Add every weighted call under `node` to `out`; (`row`, `col`) is the 1-based cell the
/// formula sits in (relative references count from it).
pub(crate) fn collect(node: &Node, row: i32, col: i32, out: &mut Vec<Call>) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n {
            Node::FunctionKind { kind, args } => {
                let lang = ironcalc_base::language::get_default_language();
                let name = bare_upper(&kind.to_localized_name(lang));
                if is_weighted(&name) {
                    out.push(Call {
                        args: args.iter().map(|a| arg_of(a, row, col)).collect(),
                        name,
                    });
                }
                stack.extend(args.iter());
            }
            other => children(other, &mut stack),
        }
    }
}

pub(crate) fn children<'a>(n: &'a Node, stack: &mut Vec<&'a Node>) {
    match n {
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            stack.push(left);
            stack.push(right);
        }
        Node::UnaryKind { right, .. } => stack.push(right),
        Node::ImplicitIntersection { child, .. } | Node::SpillRangeOperator { child } => {
            stack.push(child)
        }
        Node::FunctionKind { args, .. } => stack.extend(args.iter()),
        _ => {}
    }
}

fn abs(v: i32, absolute: bool, base: i32) -> i64 {
    i64::from(if absolute { v } else { v + base })
}

fn span(a: i64, b: i64) -> u64 {
    (b - a).unsigned_abs() + 1
}

/// Cells of the ranges inside `node` (what a range-walking function visits).
fn range_cells(node: &Node, row: i32, col: i32) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match range_shape(n, row, col) {
            Some((r, c)) => total = total.saturating_add(r.saturating_mul(c)),
            None => match n {
                Node::ArrayKind(rows) => {
                    let k: usize = rows.iter().map(Vec::len).sum();
                    total = total.saturating_add(k as u64);
                }
                other => children(other, &mut stack),
            },
        }
    }
    total
}

/// Functions IronCalc runs over the used rows only when a range is a whole column. The others walk
/// all 1,048,576 rows (measured 2026-12-27, release build, 20,000 filled rows: `COUNTIF(A:A,…)`
/// 0.4 ms a call, `AVERAGE(A:A)` 82 ms, `VLOOKUP(…,A:B,…)` 246 ms).
const CLIPS_COLUMNS: [&str; 9] = [
    "SUM",
    "COUNTIF",
    "COUNTIFS",
    "SUMIF",
    "SUMIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MINIFS",
    "MAXIFS",
];

/// Range cells one evaluation of `node` visits, for a sheet whose used area is at most `used`
/// (rows, columns). [`is_weighted`] functions have their own count; theirs is included here too.
pub(crate) fn range_reads(node: &Node, row: i32, col: i32, used: (u64, u64)) -> u64 {
    const ALL_ROWS: u64 = 1_048_576;
    const ALL_COLS: u64 = 16_384;
    let mut total = 0u64;
    let mut stack = vec![(node, false)];
    let mut inner = Vec::new();
    while let Some((n, clips)) = stack.pop() {
        if let Some((mut r, mut c)) = range_shape(n, row, col) {
            if clips && r >= ALL_ROWS {
                r = used.0;
            }
            if clips && c >= ALL_COLS {
                c = used.1;
            }
            total = total.saturating_add(r.saturating_mul(c));
            continue;
        }
        let clips = match n {
            Node::FunctionKind { kind, .. } => {
                let lang = ironcalc_base::language::get_default_language();
                CLIPS_COLUMNS.contains(&bare_upper(&kind.to_localized_name(lang)).as_str())
            }
            _ => false,
        };
        children(n, &mut inner);
        stack.extend(inner.drain(..).map(|n| (n, clips)));
    }
    total
}

/// Rows and columns of a range node, or `None` when `n` is not a range.
fn range_shape(n: &Node, row: i32, col: i32) -> Option<(u64, u64)> {
    match n {
        Node::RangeKind {
            absolute_row1,
            absolute_column1,
            row1,
            column1,
            absolute_row2,
            absolute_column2,
            row2,
            column2,
            ..
        } => Some((
            span(
                abs(*row1, *absolute_row1, row),
                abs(*row2, *absolute_row2, row),
            ),
            span(
                abs(*column1, *absolute_column1, col),
                abs(*column2, *absolute_column2, col),
            ),
        )),
        Node::OpRangeKind { left, right } => match (left.as_ref(), right.as_ref()) {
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
            ) => Some((
                span(abs(*r1, *ar1, row), abs(*r2, *ar2, row)),
                span(abs(*c1, *ac1, col), abs(*c2, *ac2, col)),
            )),
            _ => None,
        },
        _ => None,
    }
}

fn arg_of(node: &Node, row: i32, col: i32) -> Arg {
    match node {
        Node::NumberKind(n) => Arg::Number(*n),
        Node::BooleanKind(b) => Arg::Number(if *b { 1.0 } else { 0.0 }),
        Node::EmptyArgKind => Arg::Missing,
        Node::UnaryKind {
            kind: OpUnary::Minus,
            right,
        } => match arg_of(right, row, col) {
            Arg::Number(n) => Arg::Number(-n),
            other => Arg::Computed(cells_of(&other)),
        },
        Node::ReferenceKind {
            sheet_index,
            absolute_row,
            absolute_column,
            row: r,
            column: c,
            ..
        } => {
            let r = abs(*r, *absolute_row, row);
            let c = abs(*c, *absolute_column, col);
            match (u32::try_from(r - 1), u32::try_from(c - 1)) {
                (Ok(r), Ok(c)) => Arg::Cell(*sheet_index, r, c),
                _ => Arg::Computed(1),
            }
        }
        Node::ArrayKind(rows) => {
            let r = rows.len() as u64;
            let c = rows.iter().map(Vec::len).max().unwrap_or(0) as u64;
            let only_numbers = rows
                .iter()
                .flatten()
                .all(|v| matches!(v, ArrayNode::Number(_)));
            match rows.as_slice() {
                [one] if one.len() == 1 && only_numbers => match one[0] {
                    ArrayNode::Number(n) => Arg::Number(n),
                    _ => Arg::Range(r, c),
                },
                _ => Arg::Range(r, c),
            }
        }
        other => match range_shape(other, row, col) {
            Some((r, c)) => Arg::Range(r, c),
            None => Arg::Computed(range_cells(other, row, col)),
        },
    }
}

/// The worst steps of one formula's calls, with single-cell arguments read by `resolve`
/// (`Some(n)`: the cell holds the typed number n; `None`: computed, so the maximum).
fn formula_steps<'a>(
    calls: &'a [Call],
    resolve: &impl Fn(u32, u32, u32) -> Option<f64>,
) -> (u64, Option<&'a str>) {
    let mut total = 0u64;
    let mut worst: Option<(u64, &str)> = None;
    for call in calls {
        let args: Vec<Arg> = call
            .args
            .iter()
            .map(|a| match a {
                Arg::Cell(s, r, c) => match resolve(*s, *r, *c) {
                    Some(n) => Arg::Number(n),
                    None => Arg::Computed(1),
                },
                other => other.clone(),
            })
            .collect();
        let steps = worst_case_steps(&call.name, &args);
        total = total.saturating_add(steps);
        if worst.is_none_or(|(w, _)| steps > w) {
            worst = Some((steps, &call.name));
        }
    }
    (total, worst.map(|(_, n)| n))
}

/// Refuse the most costly formulas until the workbook fits [`MAX_LOOP_STEPS`]; among equal
/// costs the later cell (sheet, row, column) goes first, so the earlier copies keep computing.
pub fn check_workbook_with<'a>(
    formulas: impl Iterator<Item = ((u32, u32, u32), &'a [Call])>,
    resolve: impl Fn(u32, u32, u32) -> Option<f64>,
) -> Result<(), CostError> {
    let mut costed: Vec<((u32, u32, u32), u64, String)> = Vec::new();
    let mut total = 0u64;
    for (cell, calls) in formulas {
        let (steps, name) = formula_steps(calls, &resolve);
        if steps == 0 {
            continue;
        }
        total = total.saturating_add(steps);
        costed.push((cell, steps, name.unwrap_or_default().to_string()));
    }
    if total <= MAX_LOOP_STEPS {
        return Ok(());
    }
    // What stays is the longest run of the cheapest formulas that fits (earlier cells first
    // among equals); that is the same as refusing the most costly ones until the rest fits.
    // The budget is one for the whole workbook, never per tab.
    costed.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut kept = 0u64;
    let mut refused = Vec::new();
    for (cell, steps, name) in costed {
        match kept.checked_add(steps) {
            Some(k) if k <= MAX_LOOP_STEPS => kept = k,
            _ => refused.push((cell, name)),
        }
    }
    refused.sort();
    Err(CostError { refused, total })
}

/// [`check_workbook_with`] for formulas whose single-cell arguments all count as computed.
pub fn check_workbook(formulas: impl Iterator<Item = ParsedFormula>) -> Result<(), CostError> {
    let list: Vec<ParsedFormula> = formulas.collect();
    check_workbook_with(
        list.iter().map(|p| (p.cell, p.calls.as_slice())),
        |_, _, _| None,
    )
}
