//! G7b B3 — custom formula rules, evaluated for the cells a viewer asked for (plan
//! 2026-12-25-r5-sheets-g7b-format-plan.md, B3).

use std::time::{Duration, Instant};

use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::sheet::cond_eval::{CondError, RuleEval, MAX_RANGE_READS};
use egret_sheets::sheet::cond_rules::{check_rule, Place};
use egret_sheets::sheet::content::{hash, Grid, GridCell};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange, CondRule};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

fn grid(cells: &[(u32, u32, &str)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        let cell = GridCell {
            input: input.to_string(),
            ..GridCell::default()
        };
        g.cells.insert((*r, *c), cell);
    }
    g
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn rule(formula: &str, ranges: &[CellRange]) -> CondRule {
    serde_json::from_value(
        json!({ "id": "f", "target": { "kind": "cells", "ranges": ranges },
        "when": { "kind": "formula", "formula": formula }, "style": { "b": true } }),
    )
    .unwrap()
}

/// A1:C20: `r * 10 + c`, with B1 = 45 as a threshold in the header row and text in D.
fn numbers() -> SheetModel {
    let mut cells: Vec<(u32, u32, String)> = Vec::new();
    for r in 0..20 {
        for c in 0..3 {
            cells.push((r, c, (r * 10 + c).to_string()));
        }
        cells.push((
            r,
            3,
            ["yes", "", "TRUE", "=1/0", "=NA()"][r as usize % 5].into(),
        ));
    }
    let refs: Vec<_> = cells.iter().map(|(r, c, i)| (*r, *c, i.as_str())).collect();
    SheetModel::build(vec![
        ("s1".into(), "Plan".into(), grid(&refs)),
        ("s2".into(), "Rates".into(), grid(&[(0, 0, "95")])),
    ])
    .unwrap()
}

fn eval(m: SheetModel, area: CellRange, rules: &[CondRule]) -> (SheetModel, Vec<RuleEval>) {
    let refs: Vec<&CondRule> = rules.iter().collect();
    m.eval_rule_formulas("s1", area, &refs, None)
        .expect("the rules run")
}

/// The cells of `area` a rule matches.
fn hits(area: CellRange, r: &RuleEval) -> BTreeSet<(u32, u32)> {
    let RuleEval::Cells(v) = r else {
        panic!("no result: {r:?}")
    };
    let width = area.c1 - area.c0 + 1;
    assert_eq!(v.len() as u32, (area.r1 - area.r0 + 1) * width);
    (0..v.len() as u32)
        .filter(|i| v[*i as usize])
        .map(|i| (area.r0 + i / width, area.c0 + i % width))
        .collect()
}

fn one(formula: &str, on: CellRange, area: CellRange) -> BTreeSet<(u32, u32)> {
    let (_, out) = eval(numbers(), area, &[rule(formula, &[on])]);
    hits(area, &out[0])
}

fn column(c: u32, rows: std::ops::Range<u32>) -> BTreeSet<(u32, u32)> {
    rows.map(|r| (r, c)).collect()
}

#[test]
fn relative_and_absolute_references_shift() {
    let all = range(0, 0, 19, 2);
    // $A1 stays in column A, B$1 stays in row 1: column c compares A(r) with (c + 1) of row 1.
    assert_eq!(one("=$A1>B$1", range(0, 0, 19, 0), all), column(0, 1..20));
    assert_eq!(one("=A1>$A$11", range(0, 0, 19, 0), all), column(0, 11..20));
    assert_eq!(one("=B1>$A$11", range(0, 1, 19, 1), all), column(1, 10..20));
    // Written for B3, two columns to the right of what it reads… and one row below.
    assert_eq!(one("=A2>=100", range(2, 1, 19, 1), all), column(1, 11..20));
    assert_eq!(
        one("=Rates!$A$1<A1", range(0, 0, 19, 0), all),
        column(0, 10..20)
    );
    assert_eq!(
        one("=Plan!A1>150", range(0, 0, 19, 0), all),
        column(0, 16..20)
    );
    assert_eq!(one("=MOD(ROW(),5)=0", range(0, 2, 19, 2), all).len(), 4);
    assert_eq!(one("=COLUMN()=2", all, all), column(1, 0..20));
}

#[test]
fn area_away_from_the_anchor_matches_the_full_range() {
    let on = [range(0, 0, 9, 2), range(12, 1, 19, 2)];
    let rules = [
        rule("=A1>$A$5+COLUMN()", &on),
        rule("=SUM($A$1:A1)>200", &on),
        rule("=A1=A2-10", &on),
        rule("=ISODD(ROW()+COLUMN())", &on),
        rule("=A$1:A$20>50", &on),
    ];
    let full_area = range(0, 0, 19, 3);
    let (mut m, full) = eval(numbers(), full_area, &rules);
    let areas = [
        range(7, 1, 7, 1),
        range(5, 1, 14, 2),
        range(10, 0, 11, 3),
        range(18, 2, 40, 9),
    ];
    for area in areas {
        let (back, part) = eval(m, area, &rules);
        m = back;
        for (i, (p, f)) in part.iter().zip(&full).enumerate() {
            // The last gives several values, never one: the same everywhere.
            if i == 4 {
                assert!(area.r0 == 10 || *p == RuleEval::Failed, "{p:?}");
                assert_eq!(*f, RuleEval::Failed);
                continue;
            }
            let inside = |k: &&(u32, u32)| {
                (area.r0..=area.r1).contains(&k.0) && (area.c0..=area.c1).contains(&k.1)
            };
            let want: BTreeSet<_> = hits(full_area, f).iter().filter(inside).copied().collect();
            assert_eq!(hits(area, p), want, "rule {i} in {area:?}");
        }
    }
}

#[test]
fn text_and_error_results_do_not_match() {
    let on = range(0, 3, 19, 3);
    // D holds "yes", nothing, TRUE, #DIV/0! and #N/A in turn: only TRUE matches by itself.
    let want: BTreeSet<_> = (0..20).filter(|r| r % 5 == 2).map(|r| (r, 3)).collect();
    assert_eq!(one("=D1", on, on), want);
    assert_eq!(one("=\"TRUE\"", on, on), BTreeSet::new());
    assert_eq!(one("=0", on, on), BTreeSet::new());
    assert_eq!(one("=-0.5", on, on).len(), 20);
    assert_eq!(one("=ISERROR(D1)", on, on).len(), 8);
    // An error in every cell is no answer: the panel can say so.
    let (_, out) = eval(
        numbers(),
        on,
        &[rule("=#REF!>1", &[on]), rule("=1/0", &[on])],
    );
    assert_eq!(out, [RuleEval::Failed, RuleEval::Failed]);
}

#[test]
fn rules_that_share_cells_do_not_disturb_each_other() {
    let on = range(0, 0, 19, 2);
    let rules: Vec<CondRule> = (0..10)
        .map(|i| rule(&format!("=A1>{}", i * 20), &[on]))
        .collect();
    let (_, all) = eval(numbers(), on, &rules);
    for (i, got) in all.iter().enumerate() {
        let alone = eval(numbers(), on, &rules[i..=i]).1;
        assert_eq!(*got, alone[0], "rule {i}");
        let above = (0..20u32)
            .flat_map(|r| (0..3).map(move |c| r * 10 + c))
            .filter(|v| *v > i as u32 * 20);
        assert_eq!(hits(on, got).len(), above.count());
    }
    // Rules on cells of their own share one evaluation.
    let apart = [
        rule("=A1>1", &[range(0, 0, 9, 0)]),
        rule("=B1>1", &[range(0, 1, 9, 1)]),
        rule("=A11>1", &[range(10, 0, 19, 0)]),
    ];
    let m = numbers();
    let before = m.evaluations();
    let (m, _) = eval(m, on, &apart);
    assert_eq!(m.evaluations() - before, 1);
    let (m, _) = eval(m, on, &rules);
    assert_eq!(m.evaluations() - before, 11);
}

#[test]
fn unsupported_function_is_refused_when_saved() {
    let sheets = vec!["Plan".to_string()];
    let place = Place::Sheet {
        sheets: &sheets,
        sheet: 0,
    };
    let on = range(0, 0, 9, 0);
    for f in ["=INDIRECT(\"A1\")", "=RAND()>0.5"] {
        let r = rule(f, &[on]);
        assert_eq!(check_rule(&r, &place).unwrap_err().0, "when.formula");
        // One that is stored all the same does not run either.
        let (_, out) = eval(numbers(), on, &[r]);
        assert_eq!(out, [RuleEval::Failed], "{f}");
    }
}

#[test]
fn table_reference_in_a_rule_is_refused() {
    let on = range(0, 0, 9, 0);
    let (_, out) = eval(numbers(), on, &[rule("=SUM(Orders[Amount])>1", &[on])]);
    assert_eq!(out, [RuleEval::Failed]);
}

#[test]
fn user_formula_cannot_read_the_hidden_sheet() {
    let on = range(0, 0, 9, 0);
    let rules: Vec<CondRule> = [
        "=__cf!A1",
        "=__x!A1",
        "='__cf'!A1=1",
        "=COUNTA(__CF!A:A)>=0",
    ]
    .iter()
    .map(|f| rule(f, &[on]))
    .collect();
    let (_, out) = eval(numbers(), on, &rules);
    assert_eq!(out, vec![RuleEval::Failed; 4]);
    // A cell that names it sees no sheet, also right after rules ran.
    let mut m = numbers();
    m.grids_mut().get_mut("s2").unwrap().cells.insert(
        (5, 5),
        GridCell {
            input: "=__cf!A1".into(),
            ..GridCell::default()
        },
    );
    let touched = BTreeMap::from([("s2".to_string(), BTreeSet::from([(5, 5)]))]);
    let (m, _) = eval(m, on, &[rule("=A1>1", &[on])]);
    let mut m = m;
    m.sync(&touched).unwrap();
    let cell = m.read("s2", range(5, 5, 5, 5)).unwrap().pop().unwrap();
    assert!(
        matches!(cell.v, Cell::E { ref v, .. } if v == "#REF!"),
        "{cell:?}"
    );
}

#[test]
fn hidden_sheet_is_gone_afterwards() {
    let on = range(0, 0, 19, 3);
    let rules = [
        rule("=A1>50", &[on]),
        rule("=D1=\"yes\"", &[on]),
        rule("=TODAY()", &[on]),
    ];
    let look = |m: &SheetModel| {
        let tabs = ["s1", "s2"].map(|k| {
            (
                m.snapshot(k, 50_000).unwrap(),
                hash(&m.tab(k).unwrap().grid.to_content()),
            )
        });
        (tabs, m.approx_bytes())
    };
    let mut plain = numbers();
    let before = look(&plain);
    let (m, _) = eval(numbers(), on, &rules);
    let (mut m, _) = eval(m, on, &rules);
    assert_eq!(look(&m), before);
    // The next edit gives the same from both models.
    let touched = BTreeMap::from([("s1".to_string(), BTreeSet::from([(0, 0), (1, 5)]))]);
    let edit = |m: &mut SheetModel| {
        let mut grids = m.grids_mut();
        let g = grids.get_mut("s1").unwrap();
        for (k, input) in [((0, 0), "77"), ((1, 5), "=SUM(A1:C20)+Rates!A1")] {
            let cell = GridCell {
                input: input.into(),
                ..GridCell::default()
            };
            g.cells.insert(k, cell);
        }
        m.sync(&touched).unwrap()
    };
    assert_eq!(edit(&mut m), edit(&mut plain));
    assert_eq!(look(&m), look(&plain));
}

/// A date IronCalc panics on. The values of the sheet stay as they were in every other model, and
/// the one it happened in is gone.
#[test]
fn a_panicking_rule_leaves_values_intact() {
    let on = range(0, 0, 19, 0);
    let good = rule("=A1>50", &[on]);
    let bad = rule("=DATE(2020,99999999,1)>A1", &[on]);
    let cache = ModelCache::new(1 << 30);
    let key = CacheKey::new(Uuid::new_v4(), 1, Uuid::new_v4(), None, &BTreeMap::new());
    cache.put(key.clone(), numbers());
    let m = cache.take(&key).expect("cached");
    let before = m.snapshot("s1", 50_000);
    let failed = m.eval_rule_formulas("s1", on, &[&good, &bad], None);
    assert_eq!(failed.err(), Some(CondError::Failed));
    assert!(
        !cache.contains(&key) && cache.bytes() == 0,
        "nothing to reuse"
    );
    let (m, out) = eval(numbers(), on, &[good]);
    assert_eq!(hits(on, &out[0]).len(), 14);
    assert_eq!(m.snapshot("s1", 50_000), before);
}

/// A cell of the sheet that panics IronCalc was set aside when the model was built; rules still
/// run around it.
#[test]
fn a_cell_set_aside_before_does_not_stop_the_rules() {
    let m = SheetModel::build(vec![(
        "s1".into(),
        "Plan".into(),
        grid(&[(0, 0, "=DATE(2020,99999999,1)"), (1, 0, "7"), (2, 0, "1")]),
    )])
    .unwrap();
    let on = range(0, 0, 2, 0);
    let before = m.snapshot("s1", 100);
    let (m, out) = eval(m, on, &[rule("=A1>5", &[on])]);
    assert_eq!(hits(on, &out[0]), BTreeSet::from([(1, 0)]));
    assert_eq!(m.snapshot("s1", 100), before);
}

#[test]
fn a_passed_deadline_ends_the_request_and_the_model() {
    let on = range(0, 0, 19, 0);
    let r = rule("=A1>50", &[on]);
    let past = Instant::now() - Duration::from_millis(1);
    let out = numbers().eval_rule_formulas("s1", on, &[&r], Some(past));
    assert_eq!(out.err(), Some(CondError::TooSlow));
    let later = Instant::now() + Duration::from_secs(600);
    assert!(numbers()
        .eval_rule_formulas("s1", on, &[&r], Some(later))
        .is_ok());
    // Nothing to run: no time is needed.
    let away = range(50, 0, 60, 0);
    assert!(numbers()
        .eval_rule_formulas("s1", away, &[&r], Some(past))
        .is_ok());
}

/// The bounds hold before anything runs: each of these would keep a thread for minutes.
#[test]
fn a_rule_that_would_take_too_long_does_not_run() {
    let on = range(0, 0, 4999, 0);
    let started = Instant::now();
    let rules = [
        rule("=FACT(A1+1000000)>1", &[on]),
        rule("=A1>MATCH(A1,$A:$A,0)", &[on]),
        rule("=VLOOKUP(A1,$A:$B,2,FALSE)>1", &[on]),
        rule("=SUM($A$1:B5000)>1", &[on]),
        rule("=SUMPRODUCT($A$1:$A$1000*1)>1", &[on]),
        rule("=A1>50", &[on]),
        rule("=COUNTIF($A:$A,A1)>1", &[on]),
    ];
    let (m, out) = eval(numbers(), on, &rules);
    for (i, r) in out.iter().enumerate() {
        assert_eq!(*r == RuleEval::TooCostly, i < 5, "rule {i}: {r:?}");
    }
    assert_eq!(hits(on, &out[5]).len(), 14, "the others still answer");
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    // On few cells the same rule runs.
    let few = range(0, 0, 9, 0);
    let (_, out) = eval(m, few, &[rule("=A1>SUM($A$1:$A$5000)", &[on])]);
    assert!(matches!(out[0], RuleEval::Cells(_)));
}

/// Whole columns are read down to the last used row, so the rule people write most runs on a full
/// window; blanks below cannot change these functions.
#[test]
fn a_whole_column_is_read_to_its_last_used_row() {
    let mut cells: Vec<(u32, u32, String)> = (0..9_000).map(|r| (r, 0, r.to_string())).collect();
    cells.extend([(0, 1, "90".into()), (3, 1, "4".into())]);
    let refs: Vec<_> = cells.iter().map(|(r, c, i)| (*r, *c, i.as_str())).collect();
    let sheets = vec![
        ("s1".into(), "Plan".into(), grid(&refs)),
        (
            "s2".into(),
            "My rates, (new)".into(),
            grid(&[(0, 0, "95"), (14_999, 0, "97")]),
        ),
    ];
    let mut m = SheetModel::build(sheets).unwrap();
    let (area, on) = (range(0, 0, 499, 1), range(0, 0, 9_999, 1));
    for (f, a, b) in [
        ("=A1>AVERAGE(A:A)", 0..0, vec![0]),
        ("=A1>average( $A:$A )/100", 45..500, vec![0]),
        ("=A1=MAX(B:B,1)-47", 43..44, vec![]),
        ("=A1=MEDIAN($B:$B)", 47..48, vec![]),
        ("=A1=COUNT($B:$B)", 2..3, vec![]),
        ("=A1=LARGE($B:$B,2)", 4..5, vec![3]),
        ("=A1=MAX('My rates, (new)'!$A:$A)", 97..98, vec![]),
        ("=A1=MAX('My rates, (new)'!$A:$A)-93", 4..5, vec![3]),
        // Text that only looks like a call.
        ("=A1&\"\"=\"MAX(A:A)\"", 0..0, vec![]),
    ] {
        let (back, out) = eval(m, area, &[rule(f, &[on])]);
        m = back;
        let mut want: BTreeSet<_> = a.map(|r| (r, 0)).collect();
        want.extend(b.into_iter().map(|r| (r, 1)));
        assert_eq!(hits(area, &out[0]), want, "{f}");
    }
    // Written with its rows a column is read as it is: the same answer. Functions that do see the
    // blanks below keep the whole column.
    let mut same: Vec<String> = [
        "AVERAGE", "COUNT", "COUNTA", "MAX", "MIN", "MEDIAN", "PRODUCT",
    ]
    .iter()
    .map(|n| format!("={n}($B:$B)={n}($B$1:$B$1048576)"))
    .collect();
    for n in ["LARGE", "SMALL", "PERCENTILE.INC", "QUARTILE.INC"] {
        same.push(format!("={n}($B:$B,1)={n}($B$1:$B$1048576,1)"));
    }
    same.push("=ROWS(A:A)=1048576".into());
    same.push("=COUNTBLANK(A:A)=1048576-9000".into());
    for f in &same {
        let few = range(0, 0, 0, 0);
        let (back, out) = eval(m, few, &[rule(f, &[on])]);
        m = back;
        assert_eq!(out[0], RuleEval::Cells(vec![true]), "{f}");
    }
}

/// `$A$1:A1` grows down the column: the last cell, not the first, says what it costs.
#[test]
fn a_running_range_is_costed_at_its_largest() {
    let rows = 5_000u64;
    assert!(rows * (rows + 1) / 2 < MAX_RANGE_READS && rows * rows > MAX_RANGE_READS);
    let run = |on: CellRange| {
        let r = rule("=MAX($A$1:A1)>1", &[on]);
        eval(numbers(), on, &[r]).1.remove(0)
    };
    assert_eq!(run(range(0, 0, 4999, 0)), RuleEval::TooCostly);
    assert!(matches!(run(range(0, 0, 999, 0)), RuleEval::Cells(_)));
}

#[test]
fn an_area_over_the_limit_or_an_unknown_tab_is_refused() {
    let r = rule("=A1>1", &[range(0, 0, 0, 0)]);
    let run = |tab: &str, area| numbers().eval_rule_formulas(tab, area, &[&r], None).err();
    assert_eq!(run("s1", range(0, 0, 4999, 0)), None);
    assert_eq!(run("s1", range(0, 0, 5000, 0)), Some(CondError::BadRequest));
    assert_eq!(run("s1", range(5, 0, 4, 0)), Some(CondError::BadRequest));
    assert_eq!(
        run("s1", range(0, 0, u32::MAX, u32::MAX)),
        Some(CondError::BadRequest)
    );
    assert_eq!(run("nope", range(0, 0, 0, 0)), Some(CondError::BadRequest));
}
