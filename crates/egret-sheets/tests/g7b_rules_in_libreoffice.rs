//! G7b B7: a file colours no cell the sheet does not, as LibreOffice shows it. Random sheets and
//! rules: the colours of `format_view` against those of the exported file.
//!
//! Needs Docker and the image of `just sheets-golden` (`KEEP_IMAGE=1 just sheets-golden`), then
//! `cargo test -p egret-sheets --test g7b_rules_in_libreoffice -- --ignored --nocapture`.

mod xlsx_common;

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use egret_sheets::export::styled::{BookWriter, StyledSheet};
use egret_sheets::export::tables::{Look, PlacedCell};
use egret_sheets::sheet::cond::{CondWhen, TextOp};
use egret_sheets::sheet::cond_cells::Around;
use egret_sheets::sheet::content::{Grid, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{CellRange, ColumnType};
use serde_json::json;
use xlsx_common::*;

const ROWS: u32 = 14;
const COLS: u32 = 5;
const SHEETS: u64 = 1_000;

/// What people have in cells. No booleans: LibreOffice takes them for numbers.
const INPUTS: [&str; 18] = [
    "",
    "",
    "5",
    "0",
    "-3",
    "150",
    "2.5",
    "word",
    "a*b?~c",
    "5 apples",
    "'5",
    "=\"\"",
    "=IF(1>2,1,\"\")",
    "' ",
    "=\"   \"",
    "=\" \"&\"\"",
    "=1/0",
    "=NA()",
];

fn random_range(r: &mut Rng) -> CellRange {
    let (r0, c0) = (r.below(ROWS), r.below(COLS));
    area(r0, c0, r0 + r.below(ROWS - r0), c0 + r.below(COLS - c0))
}

/// What a custom formula finds in the file as it is here. An empty text is a blank cell there and
/// an error is text.
const SAME_FOR_A_FORMULA: [&str; 7] = ["", "5", "-3", "2.5", "word", "'5", "' "];

/// A sheet with one rule, and the connected tables on it.
fn sheet(seed: u64) -> (Grid, Vec<CellRange>) {
    let r = &mut Rng(seed);
    let tables = match r.one_in(3) {
        true => vec![random_range(r)],
        false => vec![],
    };
    let under = |at: (u32, u32)| {
        let holds = |t: &CellRange| (t.r0..=t.r1).contains(&at.0) && (t.c0..=t.c1).contains(&at.1);
        tables.iter().any(holds)
    };
    let mut g = Grid::default();
    // Few kinds of values on a sheet: many rules then need no type check.
    let kind = r.below(5);
    let from: &[&str] = if kind == 4 {
        &SAME_FOR_A_FORMULA
    } else {
        &INPUTS
    };
    let some: Vec<&str> = (0..1 + r.below(5)).map(|_| r.pick(from)).collect();
    for row in 0..ROWS {
        for col in 0..COLS {
            let input = r.pick(&some);
            if !under((row, col)) && !input.is_empty() {
                put(&mut g, row, col, input, StyleAttrs::default());
            }
        }
    }
    // Around the rules: LibreOffice shows the cells between the first and the last filled one.
    put(&mut g, 0, COLS, "end", StyleAttrs::default());
    put(&mut g, ROWS, 0, "end", StyleAttrs::default());
    let on: Vec<CellRange> = (0..1 + r.below(3)).map(|_| random_range(r)).collect();
    let a = r.pick(&["0", "5", "-3", "100"]);
    let b = r.pick(&["0", "-10", "200"]);
    let word = r.pick(&["5", "a", "*", " ", "word"]);
    let at = egret_sheets::sheet::merges::a1_cell(on[0].r0, on[0].c0);
    let when = match kind {
        0 => json!({ "kind": "empty" }),
        1 => json!({ "kind": "not_empty" }),
        2 => match r.below(8) {
            n @ 0..=5 => number(["gt", "gte", "lt", "lte", "eq", "ne"][n as usize], a, None),
            6 => number("between", a, Some(b)),
            _ => number("not_between", a, Some(b)),
        },
        3 => {
            let ops = [
                "contains",
                "not_contains",
                "starts_with",
                "ends_with",
                "equals",
            ];
            text(r.pick(&ops), word)
        }
        _ => formula(&r.pick(&[
            format!("={at}=\"\""),
            format!("=N({at})>1"),
            format!("=ISTEXT(${at})"),
            format!("=ROW({at})>4"),
        ])),
    };
    g.cond_formats = vec![rule("a", &on, when)];
    (g, tables)
}

/// The rows of the connected tables, which the file has and the grid has not.
fn rows_of(tables: &[CellRange], r: &mut Rng) -> Vec<PlacedCell> {
    let mut out = Vec::new();
    for t in tables {
        for (row, c) in (t.r0..=t.r1).flat_map(|row| (t.c0..=t.c1).map(move |c| (row, c))) {
            let v = r.pick(&[
                json!("5"),
                json!("-3"),
                json!("150"),
                json!("word"),
                json!(""),
            ]);
            let ty = match v.as_str() {
                Some("5" | "-3" | "150") => ColumnType::N,
                _ => ColumnType::S,
            };
            out.push(PlacedCell {
                r: row,
                c,
                v,
                ty,
                look: Look::Body(None),
            });
        }
    }
    out
}

/// "Does not contain" matches an empty text and no blank cell, which are the same in a file: with
/// both in its range it colours neither.
fn takes_blanks(when: &CondWhen) -> bool {
    matches!(
        when,
        CondWhen::Text {
            op: TextOp::NotContains,
            ..
        }
    )
}

/// The cells LibreOffice colours, from its HTML of the sheet.
fn coloured(html: &str) -> BTreeSet<(u32, u32)> {
    let mut out = BTreeSet::new();
    for (r, row) in html.split("<tr").skip(1).enumerate() {
        let mut c = 0;
        for cell in row.split("<td").skip(1) {
            let tag = cell.split('>').next().unwrap().to_lowercase();
            // Blank cells in a row are one.
            let wide = tag.split("colspan=\"").nth(1);
            let wide = wide.map_or(1, |w| w.split('"').next().unwrap().parse().unwrap());
            if tag.contains("bgcolor=\"#fde2e1\"") {
                out.extend((c..c + wide).map(|c| (r as u32, c)));
            }
            c += wide;
        }
    }
    out
}

#[test]
#[ignore = "needs Docker and the image egret-sheets-golden"]
fn the_file_colours_no_cell_the_sheet_does_not() {
    let d = tmp();
    let mut want = Vec::new();
    for seed in 0..SHEETS {
        let (g, tables) = sheet(seed);
        let m = SheetModel::build(vec![("s".into(), "Plan".into(), g.clone())]).unwrap();
        let t = m.tab("s").unwrap();
        let s = StyledSheet::new(
            &g,
            |r, c| m.value(t, r, c),
            None,
            1_000,
            "Plan",
            &Default::default(),
            &tables,
        );
        let path = d.0.join(format!("{seed}.xlsx"));
        let book = BookWriter::new(&path, "Plan").unwrap();
        let rows = rows_of(&tables, &mut Rng(seed ^ 0x7ab1e));
        let written = book.finish(&s, &rows, 0, &AtomicBool::new(false));
        assert!(written.unwrap().is_some());
        let around = Around {
            tables: tables.clone(),
            ..Around::default()
        };
        let all = area(0, 0, ROWS, COLS);
        let painted = m.format_view("s", all, &around, None).1;
        if !painted.skipped.is_empty() {
            println!(
                "skipped {seed}: {:?} {:?} {tables:?}",
                painted.skipped, g.cond_formats[0]
            );
        }
        let cells: BTreeSet<_> = painted.cells.iter().map(|c| (c[0], c[1])).collect();
        want.push((g, tables, cells, s.rules_left_out));
    }
    let user = std::process::Command::new("id").arg("-u").output().unwrap();
    let user = String::from_utf8(user.stdout).unwrap();
    // LibreOffice stops, with exit code 0, after some 250 files in one run.
    let script = "ls /w/*.xlsx | xargs -n 100 soffice -env:UserInstallation=file:///tmp/profile \
                  --headless --convert-to html --outdir /w/out";
    let out = std::process::Command::new("docker")
        .args(["run", "--rm", "--network", "none", "--memory", "4g"])
        .args([
            "--user",
            user.trim(),
            "-v",
            &format!("{}:/w", d.0.display()),
        ])
        .args(["--entrypoint", "sh", "egret-sheets-golden", "-c", script])
        .output()
        .expect("docker runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");

    let (mut wrong, mut fewer, mut same, mut left_out) = (0, 0, 0, 0);
    for (seed, (g, tables, want, out)) in want.iter().enumerate() {
        let html = std::fs::read_to_string(d.0.join(format!("out/{seed}.html")));
        let html = html.unwrap_or_else(|e| panic!("{seed}: {e}: {err}"));
        let got = coloured(&html);
        let rule = &g.cond_formats[0];
        let of = |cells: Vec<&(u32, u32)>| -> Vec<String> {
            let input = |k| g.cells.get(k).map_or("", |c| c.input.as_str());
            cells
                .iter()
                .map(|k| format!("{k:?}={:?}", input(k)))
                .collect()
        };
        let more = of(got.difference(want).collect());
        let less = of(want.difference(&got).collect());
        left_out += out;
        if !more.is_empty() {
            wrong += 1;
            println!(
                "WRONG {seed}: {:?} on {:?}, tables {tables:?}: {more:?}",
                rule.when, rule.target
            );
        } else if !less.is_empty() && *out == 0 && !takes_blanks(&rule.when) {
            fewer += 1;
            println!(
                "fewer {seed}: {:?} on {:?}: {less:?}",
                rule.when, rule.target
            );
        } else if !want.is_empty() && *out == 0 {
            same += 1;
        }
    }
    println!("same {same}, fewer {fewer}, wrong {wrong}, rules left out {left_out}");
    assert!(
        same > SHEETS / 3,
        "the comparison saw too few colours: {same}"
    );
    assert_eq!(wrong, 0, "files with a colour the sheet has not");
    assert_eq!(fewer, 0, "files without a colour the sheet has");
}
