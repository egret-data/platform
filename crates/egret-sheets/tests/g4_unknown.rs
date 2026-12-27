//! G4: a formula that reads a cell of a pivot without a result shows `#N/A`, never a number made
//! from empty cells.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use egret_sheets::dto::{Cell, CellRange, SheetCell};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::sheet::unknown::{Reach, Unknown, NO_VALUES_YET};

fn grid(cells: &[(u32, u32, &str)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        let cell = GridCell {
            input: input.to_string(),
            style: StyleAttrs::default(),
        };
        g.cells.insert((*r, *c), cell);
    }
    g
}

fn model(one: &[(u32, u32, &str)], two: &[(u32, u32, &str)]) -> SheetModel {
    SheetModel::build(vec![
        ("s1".into(), "One".into(), grid(one)),
        ("s2".into(), "My two".into(), grid(two)),
    ])
    .unwrap()
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn all(r0: u32, c0: u32, r1: u32, c1: u32) -> Unknown {
    Unknown {
        range: range(r0, c0, r1, c1),
        reach: Reach::All,
    }
}

/// Everything right of and below (`r`, `c`).
fn from(r: u32, c: u32) -> Unknown {
    all(r, c, MAX_ROWS - 1, MAX_COLS - 1)
}

fn show(m: &mut SheetModel, on_s1: Vec<Unknown>) {
    m.put_unknown(vec![("s1".into(), on_s1)]).unwrap();
    m.settle().unwrap();
}

fn text(m: &SheetModel, tab: &str, r: u32, c: u32) -> String {
    match m.read(tab, range(r, c, r, c)).unwrap().pop().map(|x| x.v) {
        None | Some(Cell::Null) => String::new(),
        Some(Cell::B { v }) => v.to_string(),
        Some(Cell::N { v } | Cell::S { v } | Cell::D { v } | Cell::Ts { v }) => v,
        Some(Cell::E { v, .. }) => v,
    }
}

/// The formulas of column H (from H1), read on a sheet whose A1:B3 is unknown, then known.
fn before_and_after(formulas: &[&str]) -> Vec<(String, String)> {
    let mut cells: Vec<(u32, u32, &str)> = vec![(0, 3, "7")];
    cells.extend(formulas.iter().enumerate().map(|(i, f)| (i as u32, 7, *f)));
    let mut m = model(&cells, &[]);
    show(&mut m, vec![all(0, 0, 2, 1)]);
    let read = |m: &SheetModel| -> Vec<String> {
        (0..formulas.len() as u32)
            .map(|r| text(m, "s1", r, 7))
            .collect()
    };
    let before = read(&m);
    show(&mut m, vec![]);
    before.into_iter().zip(read(&m)).collect()
}

#[test]
fn every_formula_over_an_unknown_cell_is_na_until_it_is_known() {
    // Aggregates that skip errors or count blanks would give a number from an error cell too.
    let reads = [
        ("=B2", "0"),
        ("=B2*10", "0"),
        ("=+B2", "0"),
        ("+B2", "0"),
        ("=SUM(A1:B3)", "0"),
        ("=SUM(B:B)", "0"),
        ("=SUM(2:2)", "0"),
        ("=COUNT(A1:B3)", "0"),
        ("=COUNTA(B1:B9)", "0"),
        ("=COUNTBLANK(A1:B3)", "6"),
        ("=IFERROR(B2,0)", "0"),
        ("=IFNA(B2,0)", "0"),
        ("=ISBLANK(B2)", "true"),
        ("=SUM(D1,B2)", "7"),
        ("=IF(D1=7,1,B2)", "1"),
        ("=One!$B$2&\"x\"", "x"),
    ];
    let shown = before_and_after(&reads.map(|x| x.0));
    for ((f, known), (before, after)) in reads.iter().zip(shown) {
        assert_eq!(before, "#N/A", "{f} while unknown");
        assert_eq!(after, *known, "{f} once known");
    }
    // Refused by this server, and it says so all along.
    let shown = before_and_after(&["=AGGREGATE(9,6,B1:B3)"]);
    assert_eq!(shown, [("#NAME?".to_string(), "#NAME?".to_string())]);
}

#[test]
fn formulas_that_do_not_read_one_keep_their_values() {
    let same = [
        ("=D1", "7"),
        ("=SUM(D:D)", "7"),
        ("=SUM(A4:B9)", "0"),
        ("=C1", "0"),
        ("=\"B2\"", "B2"),
        ("+5", "5"),
        ("=1/0", "#DIV/0!"),
    ];
    let shown = before_and_after(&same.map(|x| x.0));
    for ((f, want), got) in same.iter().zip(shown) {
        assert_eq!(got, (want.to_string(), want.to_string()), "{f}");
    }
}

#[test]
fn what_builds_on_such_a_formula_is_na_too() {
    let one = [
        (0, 7, "=B2"),
        (1, 7, "=IFERROR(H1,0)"),
        (2, 7, "=COUNT(H1:H2)"),
        (3, 7, "=SUM(D1:D9)"),
    ];
    let two = [
        (0, 0, "='My two'!B1"),
        (0, 1, "=One!H3+1"),
        (0, 2, "=COUNT(One!A:B)"),
        (0, 3, "=One!H4"),
        // They wait for each other and for the pivot.
        (5, 0, "=A7+One!B1"),
        (6, 0, "=A6"),
    ];
    let mut m = model(&one, &two);
    show(&mut m, vec![all(0, 0, 2, 1)]);
    for r in 0..3 {
        assert_eq!(text(&m, "s1", r, 7), "#N/A", "H{}", r + 1);
    }
    assert_eq!(text(&m, "s1", 3, 7), "0");
    for c in 0..3 {
        assert_eq!(text(&m, "s2", 0, c), "#N/A", "column {c}");
    }
    assert_eq!(text(&m, "s2", 0, 3), "0");
    assert_eq!(text(&m, "s2", 5, 0), "#N/A");
    show(&mut m, vec![]);
    assert_eq!(text(&m, "s1", 1, 7), "0");
    assert_eq!(text(&m, "s2", 0, 0), "3", "COUNT(H1:H2) + 1");
}

#[test]
fn typed_cells_are_known_and_the_grid_shows_nothing_new() {
    let mut m = model(
        &[
            (1, 1, "42"),
            (0, 7, "=B2"),
            (1, 7, "=SUM(B1:B2)"),
            (2, 7, "=B3"),
        ],
        &[],
    );
    show(&mut m, vec![from(0, 0)]);
    assert_eq!(text(&m, "s1", 1, 1), "42");
    assert_eq!(text(&m, "s1", 0, 7), "42");
    assert_eq!(text(&m, "s1", 1, 7), "#N/A", "B1 is not known");
    assert_eq!(text(&m, "s1", 2, 7), "#N/A");
    let snap = m.snapshot("s1", 100).unwrap();
    assert_eq!(snap.cells.len(), 4, "only what the grid holds");
    let why = snap.cells.iter().find(|x| (x.r, x.c) == (2, 7)).unwrap();
    let na = Cell::E {
        v: "#N/A".into(),
        m: Some(NO_VALUES_YET.into()),
    };
    assert_eq!((&why.v, why.i.as_deref()), (&na, Some("=B3")));
    // A range filled completely by typed values is known.
    let mut m = model(&[(0, 0, "1"), (1, 0, "2"), (0, 7, "=SUM(A1:A2)")], &[]);
    show(&mut m, vec![from(0, 0)]);
    assert_eq!(text(&m, "s1", 0, 7), "3");
}

fn edit(m: &mut SheetModel, cells: &[(u32, u32, &str)]) -> Vec<(String, SheetCell)> {
    for (r, c, input) in cells {
        let mut grids = m.grids_mut();
        let g = grids.get_mut("s1").unwrap();
        g.cells.extend(grid(&[(*r, *c, input)]).cells);
    }
    let at = cells.iter().map(|x| (x.0, x.1)).collect();
    m.sync(&BTreeMap::from([("s1".to_string(), at)])).unwrap().0
}

#[test]
fn an_edit_moves_a_formula_in_and_out() {
    let mut m = model(&[(0, 7, "=B2+1"), (1, 7, "=FACT(B3)")], &[]);
    show(&mut m, vec![from(0, 0)]);
    let changed = edit(&mut m, &[(1, 1, "4")]);
    assert!(changed.iter().any(|(_, x)| (x.r, x.c) == (0, 7)));
    assert_eq!(text(&m, "s1", 0, 7), "5");
    edit(&mut m, &[(0, 7, "=B9")]);
    assert_eq!(text(&m, "s1", 0, 7), "#N/A");
    edit(&mut m, &[(0, 7, "=1+1")]);
    assert_eq!(text(&m, "s1", 0, 7), "2");
    // Set aside for its cost while it was known, and back again.
    edit(&mut m, &[(2, 1, "1E12")]);
    assert_eq!(text(&m, "s1", 1, 7), "#NUM!");
    edit(&mut m, &[(2, 1, "")]);
    assert_eq!(text(&m, "s1", 1, 7), "#N/A");
    show(&mut m, vec![]);
    assert_eq!(text(&m, "s1", 1, 7), "1");
}

#[test]
fn a_failed_pivot_reaches_only_where_its_output_could_be() {
    let failed = |c1: u32, objects: Vec<CellRange>| Unknown {
        range: range(2, 1, MAX_ROWS - 1, c1),
        reach: Reach::UntilFilled(objects),
    };
    let one = [
        (6, 1, "x"),
        (0, 7, "=B4"),
        (1, 7, "=B9"),
        (2, 7, "=SUM(C:C)"),
        (3, 7, "=SUM(D:D)"),
        (4, 7, "=C9"),
        (5, 7, "=A4"),
    ];
    let mut m = model(&one, &[]);
    // B3 and two columns: B7 is filled, so an output that got past row 6 would be blocked.
    show(&mut m, vec![failed(2, vec![])]);
    let shown = |m: &SheetModel| (0..6).map(|r| text(m, "s1", r, 7)).collect::<Vec<_>>();
    assert_eq!(shown(&m), ["#N/A", "0", "#N/A", "0", "0", "0"]);
    // A table on C3 stops it as well.
    show(&mut m, vec![failed(2, vec![range(2, 2, 5, 3)])]);
    assert_eq!(shown(&m), ["#N/A", "0", "0", "0", "0", "0"]);
}

#[test]
fn a_large_sheet_is_worked_out_fast() {
    // 60,000 running formulas over one unknown cell, each of them on the one before.
    let inputs: Vec<String> = (0..60_000)
        .map(|r| match r {
            0 => "=A1".into(),
            r => format!("=C{r}+D{}", r + 1),
        })
        .collect();
    let mut cells: Vec<(u32, u32, &str)> = vec![];
    cells.extend(
        inputs
            .iter()
            .enumerate()
            .map(|(r, f)| (r as u32, 2, f.as_str())),
    );
    let one = ("s1".to_string(), "One".to_string(), grid(&cells));
    let mut m = SheetModel::assemble(vec![one], None).unwrap();
    let t = Instant::now();
    show(&mut m, vec![all(0, 0, 0, 0)]);
    let took = t.elapsed();
    eprintln!("60,000 formulas held in {took:?}");
    assert_eq!(text(&m, "s1", 59_999, 2), "#N/A");
    assert!(took < Duration::from_secs(10), "{took:?}");
}
