//! G7b B4 step 4 — how long the colours of one request take. Release build:
//! `cargo test --release -p egret-sheets --test g7b_format_view_speed -- --ignored --nocapture`

use std::time::Instant;

use egret_sheets::sheet::cond_cells::Around;
use egret_sheets::sheet::content::{Grid, GridCell};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{CellRange, CondRule};
use serde_json::{json, Value};

/// `cells` filled cells in 20 columns, the first `formulas` of them formulas.
fn grid(cells: u32, formulas: u32, rules: Vec<Value>) -> Grid {
    let mut g = Grid::default();
    for i in 0..cells {
        let (r, c) = (i / 20, i % 20);
        let input = match i < formulas {
            true if r > 0 => format!("={}{}*2+1", (b'A' + c as u8) as char, r),
            _ => ((i * 7919) % 100_003).to_string(),
        };
        g.cells.insert(
            (r, c),
            GridCell {
                input,
                ..GridCell::default()
            },
        );
    }
    g.cond_formats = rules
        .into_iter()
        .map(|r| serde_json::from_value::<CondRule>(r).unwrap())
        .collect();
    g
}

fn rule(i: usize, when: Value) -> Value {
    let on = [CellRange {
        r0: 0,
        c0: 0,
        r1: 9_999,
        c1: 19,
    }];
    let mut r =
        json!({ "id": format!("r{i}"), "target": { "kind": "cells", "ranges": on }, "when": when });
    if r["when"]["kind"] != "scale" {
        r["style"] = json!({ "fill": format!("#{i:06x}") });
    }
    r
}

fn measure(what: &str, g: Grid) {
    let mut m = SheetModel::build(vec![("s".into(), "S".into(), g)]).unwrap();
    let area = CellRange {
        r0: 100,
        c0: 0,
        r1: 349,
        c1: 19,
    };
    let mut times = Vec::new();
    for _ in 0..5 {
        let at = Instant::now();
        let (back, out) = m.format_view("s", area, &Around::default(), None);
        times.push(at.elapsed().as_millis());
        assert!(out.skipped.is_empty(), "{what}: {:?}", out.skipped);
        m = back.unwrap();
    }
    println!("{what}: first {} ms, then {:?} ms", times[0], &times[1..]);
}

/// What the temporary sheet costs by itself: IronCalc reads every formula again when a sheet comes
/// or goes.
fn parts(formulas: i32) {
    let mut m = ironcalc_base::Model::new_empty("m", "en", "UTC", "en").unwrap();
    for i in 0..formulas {
        let (r, c) = (i / 20 + 2, i % 20 + 1);
        let name = (b'A' + (c - 1) as u8) as char;
        let f = format!("={name}{}*2+1", r - 1);
        m.set_user_input(0, r, c, f).unwrap();
    }
    m.evaluate();
    let time = |what: &str, f: &mut dyn FnMut()| {
        let at = Instant::now();
        f();
        format!("{what} {:.1} ms", at.elapsed().as_secs_f64() * 1e3)
    };
    let a = time("add", &mut || m.add_sheet("__cf").unwrap());
    let b = time("evaluate", &mut || m.evaluate());
    let c = time("remove", &mut || m.delete_sheet(1).unwrap());
    println!("{formulas} formulas alone, first of its parts: {a}, {b}, {c}");
}

#[test]
#[ignore = "a measurement; needs a release build"]
fn how_long_a_request_takes() {
    for n in [1_000, 10_000, 50_000] {
        parts(n);
    }
    let simple = |n: usize| {
        (0..n)
            .map(|i| {
                rule(
                    i,
                    json!({ "kind": "number", "op": "gt", "a": (i * 1000).to_string() }),
                )
            })
            .collect::<Vec<_>>()
    };
    let scales = || {
        (0..100).map(|i| {
        let at = json!({ "kind": "percent", "value": i.to_string(), "color": "#ff0000" });
        rule(i, json!({ "kind": "scale", "min": at, "max": { "kind": "max", "color": "#00ff00" } }))
    }).collect::<Vec<_>>()
    };
    let formula = |n: usize| {
        (0..n)
            .map(|i| {
                rule(
                    i,
                    json!({ "kind": "formula", "formula": format!("=A1>{}", i * 1000) }),
                )
            })
            .collect::<Vec<_>>()
    };
    measure(
        "200,000 values, 100 number rules",
        grid(200_000, 0, simple(100)),
    );
    measure("200,000 values, 100 scales", grid(200_000, 0, scales()));
    measure(
        "200,000 values, 10 formula rules",
        grid(200_000, 0, formula(10)),
    );
    for n in [1_000, 10_000, 50_000] {
        measure(
            &format!("200,000 cells of which {n} formulas, 1 formula rule"),
            grid(200_000, n, formula(1)),
        );
        measure(
            &format!("200,000 cells of which {n} formulas, 10 formula rules"),
            grid(200_000, n, formula(10)),
        );
    }
}
