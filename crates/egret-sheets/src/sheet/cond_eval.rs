//! Custom formula rules, evaluated for the cells a viewer asked for (G7b B3).
//!
//! The formulas run in a temporary sheet of the viewer's own model, each at the address of the
//! cell it is for, so `ROW()` and a range read as one cell give what the own cell would give. They
//! can read what the viewer's cells already show and nothing else: tables and hidden sheets are
//! refused when a rule is saved and again here.
//!
//! IronCalc cannot be stopped, so what a rule may cost is bounded before it runs: the loops of G6
//! ([`crate::sheet::cost`]) and the range cells all its copies read ([`MAX_RANGE_READS`]).

use std::time::Instant;

use ironcalc_base::cell::CellValue;
use ironcalc_base::types::{Cell as IronCell, CellType};

use crate::cond_dto::FORMAT_VIEW_MAX_CELLS;
use crate::dto::CellRange;
use crate::sheet::cond::{CondRule, CondTarget, CondWhen};
use crate::sheet::cond_rules::{offset, reads_table};
use crate::sheet::cost;
use crate::sheet::model::SheetModel;
use crate::sheet::shift::{self, Edit};
use crate::sheet::whitelist::{self, Verdict};

/// Name of the temporary sheet. No formula can name it: every name starting with `__` is refused.
pub const COND_SHEET: &str = "__cf";

/// Range cells the rule formulas of one request may read, all their copies together. IronCalc
/// reads one in 13 to 120 ns (release build, 2026-12-27), so this is 0.3 to 2.4 s at most.
pub const MAX_RANGE_READS: u64 = 20_000_000;

/// Functions whose result blank cells never change. IronCalc still walks all 1,048,576 rows of a
/// whole column for them (82 ms for `AVERAGE(A:A)`), once per coloured cell.
const PASS_BLANKS: [&str; 11] = [
    "AVERAGE",
    "COUNT",
    "COUNTA",
    "LARGE",
    "MAX",
    "MEDIAN",
    "MIN",
    "PERCENTILE.INC",
    "PRODUCT",
    "QUARTILE.INC",
    "SMALL",
];

/// `A:C` as `A$1:C$9` for `rows` 9; `None` when `arg` is not whole columns.
fn first_rows(arg: &str, rows: u64) -> Option<String> {
    let (sheet, cols) = match arg.rfind('!') {
        Some(i) => arg.split_at(i + 1),
        None => ("", arg),
    };
    let (a, b) = cols.trim().split_once(':')?;
    let column = |c: &str| {
        let c = c.strip_prefix('$').unwrap_or(c);
        (1..=3).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphabetic())
    };
    (column(a) && column(b)).then(|| format!("{sheet}{a}$1:{b}${rows}"))
}

/// `formula` with the whole columns that [`PASS_BLANKS`] functions read cut at `rows`, the last
/// used row of the workbook: `=A1>AVERAGE(A:A)` costs what the sheet holds. Only plain arguments
/// are cut: in `COUNT(IF(A:A="",1))` the blanks do count.
fn to_last_row(formula: &str, rows: u64) -> String {
    let mut out = String::with_capacity(formula.len() + 16);
    let mut rest = formula;
    while let Some(ch) = rest.chars().next() {
        if ch == '"' || ch == '\'' {
            let end = rest[1..].find(ch).map_or(rest.len(), |i| i + 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let name = rest
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$')))
            .unwrap_or(rest.len());
        if name == 0 {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        out.push_str(&rest[..name]);
        let known = PASS_BLANKS.contains(&cost::bare_upper(&rest[..name]).as_str());
        rest = &rest[name..];
        let Some(args) = rest.strip_prefix('(').filter(|_| known) else {
            continue;
        };
        let (mut quoted, mut from, mut cut) = (false, 0, Vec::new());
        for (i, c) in args.char_indices() {
            match c {
                '\'' => quoted = !quoted,
                _ if quoted => {}
                ',' | ')' => {
                    let arg = &args[from..i];
                    cut.push(first_rows(arg, rows).unwrap_or_else(|| arg.to_string()));
                    from = i + 1;
                    if c == ')' {
                        out.push('(');
                        out.push_str(&cut.join(","));
                        out.push(')');
                        rest = &args[from..];
                        break;
                    }
                }
                c if c.is_alphanumeric() || " $:.!_".contains(c) => {}
                _ => break,
            }
        }
    }
    out
}

/// What one formula rule gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleEval {
    /// Whether each cell of the area matches, row by row; false outside the rule's ranges.
    Cells(Vec<bool>),
    /// It would take too long on this area; it did not run.
    TooCostly,
    /// The formula cannot run, or gave an error in every cell of the area it is for.
    Failed,
}

/// Why no rule gave an answer. The model is gone: it stopped in the middle of an evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CondError {
    /// The deadline passed.
    TooSlow,
    /// IronCalc panicked or refused the temporary sheet.
    Failed,
    /// No such sheet tab, or an area over [`FORMAT_VIEW_MAX_CELLS`]. Nothing ran.
    BadRequest,
}

/// The formulas of one rule for the cells of the area.
struct Job {
    rule: usize,
    /// (row, column, place in the area).
    cells: Vec<(u32, u32, usize)>,
    formula: String,
    anchor: (u32, u32),
}

fn place(area: &CellRange, r: u32, c: u32) -> usize {
    (r - area.r0) as usize * (area.c1 - area.c0 + 1) as usize + (c - area.c0) as usize
}

pub(super) fn cells_of(
    area: &CellRange,
    ranges: &[CellRange],
    size: usize,
) -> Vec<(u32, u32, usize)> {
    let mut seen = vec![false; size];
    let mut out = Vec::new();
    for range in ranges {
        for r in range.r0.max(area.r0)..=range.r1.min(area.r1) {
            for c in range.c0.max(area.c0)..=range.c1.min(area.c1) {
                let at = place(area, r, c);
                if !std::mem::replace(&mut seen[at], true) {
                    out.push((r, c, at));
                }
            }
        }
    }
    out
}

impl SheetModel {
    /// Evaluate the custom formulas of `rules`, rules of sheet tab `tab`, for the cells of
    /// `area`. One answer per rule, in order.
    ///
    /// Takes the model and gives it back only when everything went well: after a panic or a
    /// passed `deadline` it is dropped, so it cannot reach the cache. Between two evaluations the
    /// deadline is checked; one evaluation that already runs is not interrupted.
    pub fn eval_rule_formulas(
        mut self,
        tab: &str,
        area: CellRange,
        rules: &[&CondRule],
        deadline: Option<Instant>,
    ) -> Result<(Self, Vec<RuleEval>), CondError> {
        let Some(sheet) = self.tab(tab).map(|t| t.sheet) else {
            return Err(CondError::BadRequest);
        };
        if area.r1 < area.r0 || area.c1 < area.c0 {
            return Err(CondError::BadRequest);
        }
        let lines = |lo: u32, hi: u32| u64::from(hi - lo) + 1;
        let size = lines(area.r0, area.r1).saturating_mul(lines(area.c0, area.c1));
        if size > FORMAT_VIEW_MAX_CELLS {
            return Err(CondError::BadRequest);
        }
        let size = size as usize;
        let mut out: Vec<RuleEval> = Vec::with_capacity(rules.len());
        let mut jobs = Vec::new();
        let mut spent = Spent {
            used: self.used(),
            reads: 0,
            calls: Vec::new(),
        };
        for (i, rule) in rules.iter().enumerate() {
            let (CondTarget::Cells { ranges }, CondWhen::Formula { formula }) =
                (&rule.target, &rule.when)
            else {
                out.push(RuleEval::Failed);
                continue;
            };
            let job = Job {
                rule: i,
                cells: cells_of(&area, ranges, size),
                formula: to_last_row(formula, spent.used.0),
                anchor: ranges.first().map_or((0, 0), |r| (r.r0, r.c0)),
            };
            if job.cells.is_empty() {
                out.push(RuleEval::Cells(vec![false; size]));
                continue;
            }
            match self.admit(sheet, &job, &mut spent) {
                Ok(()) => {
                    out.push(RuleEval::Cells(vec![false; size]));
                    jobs.push(job);
                }
                Err(refused) => out.push(refused),
            }
        }
        if !jobs.is_empty() {
            self.run_jobs(sheet, jobs, size, &mut out, deadline)?;
        }
        Ok((self, out))
    }

    /// Rows and columns that hold every cell of every sheet tab, pivot output included.
    fn used(&self) -> (u64, u64) {
        let cells = self.tabs().iter().flat_map(|t| t.grid.cells.keys());
        let typed = cells.map(|k| (k.0 + 1, k.1 + 1));
        let ends = typed.chain(self.overlays.values().map(|o| o.end()));
        let (rows, cols) = ends.fold((1, 1), |(r, c), k| (k.0.max(r), k.1.max(c)));
        (u64::from(rows), u64::from(cols))
    }

    /// Whether `job` may run: every copy passes the function whitelist, and the request stays
    /// inside both cost limits with it.
    fn admit(&self, sheet: u32, job: &Job, spent: &mut Spent) -> Result<(), RuleEval> {
        if reads_table(&job.formula) {
            return Err(RuleEval::Failed);
        }
        let used = spent.used;
        let check = |r: u32, c: u32| {
            let own = offset(&job.formula, job.anchor, (r, c));
            let ctx = whitelist::Context {
                sheets: self.sheet_names(),
                sheet,
                row: r,
                col: c,
            };
            whitelist::check_reading(&own, &ctx, |node, row, col| {
                cost::range_reads(node, row, col, used)
            })
        };
        let first = &job.cells[0];
        let (verdict, calls, _) = check(first.0, first.1);
        if verdict != Verdict::Allowed {
            return Err(match verdict {
                Verdict::RangeTooLarge | Verdict::TooCostly(_) => RuleEval::TooCostly,
                _ => RuleEval::Failed,
            });
        }
        // The size of a range like $A$1:A1 is linear on each side of the point where its ends
        // meet, so over the cells it is largest at a corner of the area they span.
        let span = |f: fn(&(u32, u32, usize)) -> u32| {
            let (lo, hi) = job
                .cells
                .iter()
                .map(f)
                .fold((u32::MAX, 0), |(lo, hi), v| (v.min(lo), v.max(hi)));
            [lo, hi]
        };
        let mut most = 0;
        for r in span(|c| c.0) {
            for c in span(|c| c.1) {
                let (verdict, _, reads) = check(r, c);
                if verdict == Verdict::RangeTooLarge {
                    return Err(RuleEval::TooCostly);
                }
                most = reads.max(most);
            }
        }
        let reads = spent
            .reads
            .saturating_add(most.saturating_mul(job.cells.len() as u64));
        if reads > MAX_RANGE_READS {
            return Err(RuleEval::TooCostly);
        }
        // Only a formula with a looping function costs more in one cell than in another.
        if !calls.is_empty() {
            let copies: Vec<_> = job
                .cells
                .iter()
                .map(|&(r, c, _)| ((u32::MAX - job.rule as u32, r, c), check(r, c).1))
                .collect();
            let all = spent.calls.iter().chain(&copies);
            if !self.affords(all.map(|(k, c)| (*k, c.as_slice()))) {
                return Err(RuleEval::TooCostly);
            }
            spent.calls.extend(copies);
        }
        spent.reads = reads;
        Ok(())
    }

    /// Run the jobs in the temporary sheet. Rules that share a cell take turns, because each
    /// formula needs the address of its own cell; the others run together.
    fn run_jobs(
        &mut self,
        sheet: u32,
        jobs: Vec<Job>,
        size: usize,
        out: &mut [RuleEval],
        deadline: Option<Instant>,
    ) -> Result<(), CondError> {
        let in_time = || match deadline {
            Some(d) if Instant::now() >= d => Err(CondError::TooSlow),
            _ => Ok(()),
        };
        in_time()?;
        let mut turns: Vec<(Vec<bool>, Vec<Job>)> = Vec::new();
        for job in jobs {
            let free = |taken: &[bool]| job.cells.iter().all(|c| !taken[c.2]);
            let turn = match turns.iter().position(|(taken, _)| free(taken)) {
                Some(i) => &mut turns[i],
                None => {
                    turns.push((vec![false; size], Vec::new()));
                    turns.last_mut().expect("just pushed")
                }
            };
            job.cells.iter().for_each(|c| turn.0[c.2] = true);
            turn.1.push(job);
        }
        let here = self.sheet_names()[sheet as usize].clone();
        let cf = self.sheet_names().len() as u32;
        self.guarded(|m| m.model.add_sheet(COND_SHEET))?;
        for (_, jobs) in &turns {
            for job in jobs {
                // Once with the sheet's name, then shifted: a name does not change with the cell.
                let qualify = Edit::Qualify { tab: &here };
                let named = shift::rewrite(&job.formula, &here, &qualify);
                let named = named.as_deref().unwrap_or(&job.formula);
                for &(r, c, _) in &job.cells {
                    let own = offset(named, job.anchor, (r, c));
                    self.guarded(|m| m.model.set_user_input(cf, r as i32 + 1, c as i32 + 1, own))?;
                }
                in_time()?;
            }
            if !self.guarded_evaluate() {
                return Err(CondError::Failed);
            }
            in_time()?;
            for job in jobs {
                let mut errors = 0;
                let mut hits = vec![false; size];
                for &(r, c, at) in &job.cells {
                    match self.rule_result(cf, r, c) {
                        Some(hit) => hits[at] = hit,
                        None => errors += 1,
                    }
                    let clear = (cf, r as i32 + 1, c as i32 + 1);
                    self.guarded(|m| {
                        m.model
                            .set_user_input(clear.0, clear.1, clear.2, String::new())
                    })?;
                }
                out[job.rule] = if errors == job.cells.len() {
                    RuleEval::Failed
                } else {
                    RuleEval::Cells(hits)
                };
            }
        }
        self.guarded(|m| m.model.delete_sheet(cf))
    }

    /// One IronCalc call on the model; a panic or a refusal ends the request.
    fn guarded(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), CondError> {
        match whitelist::parse_guarded(|| f(self)) {
            Ok(Ok(())) => Ok(()),
            _ => Err(CondError::Failed),
        }
    }

    /// `TRUE` and numbers other than 0 match; text, blanks, `FALSE` and 0 do not; `None` for an
    /// error. A formula that gives several values has none for its cell, wherever its neighbours
    /// are, so it counts as an error too.
    fn rule_result(&self, cf: u32, r: u32, c: u32) -> Option<bool> {
        let (row, col) = (r as i32 + 1, c as i32 + 1);
        let cell = self.model.workbook.worksheet(cf).ok()?.cell(row, col);
        if let Some(IronCell::ArrayFormula { r: (w, h), .. }) = cell.as_deref() {
            if *w > 1 || *h > 1 {
                return None;
            }
        }
        if self.model.get_cell_type(cf, row, col) == Ok(CellType::ErrorValue) {
            return None;
        }
        Some(
            match self.model.get_cell_value_by_index(cf, row, col).ok()? {
                CellValue::Boolean(b) => b,
                CellValue::Number(n) => n != 0.0,
                CellValue::String(_) | CellValue::None => false,
            },
        )
    }
}

/// What the rules admitted so far cost.
struct Spent {
    /// [`SheetModel::used`].
    used: (u64, u64),
    reads: u64,
    calls: Vec<((u32, u32, u32), Vec<cost::Call>)>,
}

#[cfg(test)]
mod tests {
    use crate::sheet::content::{Grid, GridCell};
    use crate::sheet::model::SheetModel;
    use crate::sheet::shift::{self, Edit};

    pub(super) const TAB: &str = "Bob's plan 1";

    fn put(g: &mut Grid, r: u32, c: u32, input: &str) {
        let cell = GridCell {
            input: input.into(),
            ..GridCell::default()
        };
        g.cells.insert((r, c), cell);
    }

    /// Numbers, text, blanks, errors, dates and booleans in A1:F12, and a second sheet.
    pub(super) fn book() -> Vec<(String, String, Grid)> {
        let (mut a, mut b) = (Grid::default(), Grid::default());
        for r in 0..12u32 {
            put(&mut a, r, 0, &format!("{}", (r * 37) % 11));
            put(
                &mut a,
                r,
                1,
                ["apple", "Pear", "", "TRUE", "7", "'7"][r as usize % 6],
            );
            put(&mut a, r, 2, &format!("=A{}*2-B{}", r + 1, r + 1));
            put(&mut a, r, 3, &format!("2026-12-{:02}", r + 10));
            put(
                &mut a,
                r,
                4,
                ["=1/0", "=NA()", "0", "", "-3.5", "=\"\""][r as usize % 6],
            );
            put(&mut a, r, 5, &format!("=SUM(A$1:A{})", r + 1));
            put(&mut b, r, 0, &format!("{}", r * r));
        }
        vec![
            ("s1".into(), TAB.into(), a),
            ("s2".into(), "Rates".into(), b),
        ]
    }

    pub(super) const FORMULAS: &[&str] = &[
        "=$A1>B$1",
        "=A1>$A$3",
        "=A1=A2",
        "=C1>5",
        "=$F1>=20",
        "=A1",
        "=B1",
        "=E1",
        "=ISERROR(E1)",
        "=ISBLANK(E1)",
        "=B1=\"apple\"",
        "=B1&\"!A1\"=\"pear!a1\"",
        "=LEN(B1)>3",
        "=COUNTIF($A$1:$A$12,A1)>1",
        "=A1=MAX($A:$A)",
        "=A1>AVERAGE(A$1:A$12)",
        "=SUM(A1:C2)>10",
        "=SUM(Rates!$1:$1)>=0",
        "=MOD(ROW(),2)=0",
        "=MOD(COLUMN(),2)=0",
        "=ROW()+COLUMN()",
        "=ROW(A1)>4",
        "=A$1:A$12>5",
        "=SUM(--(A$1:A$12>5))>A1",
        "=SUMPRODUCT((A$1:A$12>2)*1)>A1",
        "=Rates!A1>10",
        "=rates!$A$4<A1",
        "='Bob''s plan 1'!A1>4",
        "=A1>Rates!A1",
        "=VLOOKUP(A1,Rates!$A$1:$A$12,1,FALSE)",
        "=INDEX($A$1:$C$12,MATCH(B1,$B$1:$B$12,0),1)>3",
        "=XLOOKUP(A1,$A$1:$A$12,$F$1:$F$12)>9",
        "=IF(A1>5,TRUE,\"\")",
        "=IFERROR(E1,TRUE)",
        "=AND(A1>2,A1<9)",
        "=OR(B1=\"\",NOT(A1>2))",
        "=D1>DATE(2026,12,15)",
        "=WEEKDAY(D1)=1",
        "=D1<TODAY()",
        "=TEXT(D1,\"mm\")=\"12\"",
        "=Gone!A1>1",
        "=#REF!>1",
        "={1,2,3}",
        "=1=1",
        "= A1 > 3 ",
        "=a1>$a$2",
    ];

    /// Plan B3 step 1: a formula shifted with Egret's helper and qualified with its sheet gives
    /// the same from the same address of a hidden sheet as from its own cell. The cells it is
    /// tried in, H1:J12, are read by none of the formulas but the whole-row one, which is tried
    /// on a sheet where they are empty.
    #[test]
    fn a_hidden_sheet_gives_what_the_own_cell_gives() {
        let mut own = SheetModel::build(book()).unwrap();
        let mut hidden = SheetModel::build(book()).unwrap();
        hidden.model.add_sheet("__cf").unwrap();
        let cf = hidden.tabs().len() as u32 + 1;
        let mut differ = Vec::new();
        let mut only_errors = Vec::new();
        for f in FORMULAS {
            let mut values = 0;
            for (r, c) in [(0, 7), (4, 7), (11, 7), (2, 8), (7, 9)] {
                let at = Edit::Offset {
                    dr: i64::from(r),
                    dc: 0,
                };
                let shifted = shift::rewrite(f, "", &at).unwrap_or_else(|| f.to_string());
                let to = Edit::Qualify { tab: TAB };
                let qualified = shift::rewrite(&shifted, TAB, &to).unwrap_or(shifted.clone());
                let (row, col) = (r + 1, c + 1);
                own.model
                    .set_user_input(0, row, col, shifted.clone())
                    .unwrap();
                hidden
                    .model
                    .set_user_input(cf, row, col, qualified.clone())
                    .unwrap();
                own.model.evaluate();
                hidden.model.evaluate();
                let read = |m: &SheetModel, sheet| {
                    let value = m.model.get_cell_value_by_index(sheet, row, col).unwrap();
                    format!("{value:?} {:?}", m.model.get_cell_type(sheet, row, col))
                };
                let (a, b) = (read(&own, 0), read(&hidden, cf));
                values += usize::from(!a.contains("ErrorValue"));
                if a != b {
                    differ.push(format!("{shifted} at ({r}, {c}): {a}; as {qualified}: {b}"));
                }
                own.model
                    .set_user_input(0, row, col, String::new())
                    .unwrap();
                hidden
                    .model
                    .set_user_input(cf, row, col, String::new())
                    .unwrap();
            }
            if values == 0 {
                only_errors.push(*f);
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
        // Two errors agree about nothing: every other formula gave a value somewhere.
        assert_eq!(
            only_errors,
            ["=rates!$A$4<A1", "=Gone!A1>1", "=#REF!>1"],
            "IronCalc reads sheet names with their case"
        );
        // The address matters: at another row the same text gives something else.
        let mut at = |row| {
            let f = "=MOD(ROW(),2)=0".to_string();
            hidden.model.set_user_input(cf, row, 1, f).unwrap();
            hidden.model.evaluate();
            hidden.model.get_cell_value_by_index(cf, row, 1).unwrap()
        };
        assert_ne!(at(4), at(5));
    }
}
