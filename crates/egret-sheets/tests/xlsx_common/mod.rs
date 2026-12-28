//! Shared by the XLSX tests of formats and rules (G7b B7, B8): a sheet to a file and back, and
//! what the two must have in common.
#![allow(dead_code)]

use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use egret_sheets::export::styled::{write_styled_sheet, StyledSheet};
use egret_sheets::export::Written;
use egret_sheets::import::{
    convert_with_formats, detect, read_xlsx_with_formats, ImportCommit, ImportCommitColumn,
    ImportWarningCode, Limits,
};
use egret_sheets::sheet::cond::CondTarget;
use egret_sheets::sheet::content::{Grid, GridCell, StoredFrozen, StyleAttrs};
use egret_sheets::sheet::shift::{self, Edit};
use egret_sheets::{BorderSide, BorderStyle, Cell, CellRange, CondRule, CondWhen, VAlign, Wrap};
use serde_json::json;

pub struct Tmp(pub PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub static SEQ: AtomicU32 = AtomicU32::new(0);

pub fn tmp() -> Tmp {
    let p = std::env::temp_dir().join(format!(
        "egret-g7b7-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&p).unwrap();
    Tmp(p)
}

pub fn area(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

pub fn put(g: &mut Grid, r: u32, c: u32, input: &str, style: StyleAttrs) {
    g.cells.insert(
        (r, c),
        GridCell {
            input: input.into(),
            style,
        },
    );
}

/// The value of an input that is no formula: `'x` is text, `TRUE` a boolean, the rest numbers
/// and words.
pub fn value(input: &str) -> Cell {
    if input.is_empty() {
        Cell::Null
    } else if let Some(t) = input.strip_prefix('\'') {
        Cell::S { v: t.into() }
    } else if input.starts_with('#') {
        let v = input.into();
        Cell::E { v, m: None }
    } else if input == "TRUE" || input == "FALSE" {
        Cell::B { v: input == "TRUE" }
    } else if input.parse::<f64>().is_ok() {
        Cell::N { v: input.into() }
    } else {
        Cell::S { v: input.into() }
    }
}

pub fn styled(g: &Grid, selection: Option<CellRange>, max_rows: u64) -> StyledSheet {
    styled_without(g, selection, max_rows, &[])
}

/// `tables`: cells under connected tables.
pub fn styled_over(g: &Grid, tables: &[CellRange]) -> StyledSheet {
    let values = values(g);
    let value = |r, c| values.get(&(r, c));
    StyledSheet::new(
        g,
        value,
        None,
        1_000_000,
        "Plan",
        &Default::default(),
        tables,
    )
}

fn values(g: &Grid) -> std::collections::HashMap<(u32, u32), Cell> {
    g.cells.iter().map(|(k, c)| (*k, value(&c.input))).collect()
}

/// The rules named in `hidden` may not run for the exporter.
pub fn styled_without(
    g: &Grid,
    selection: Option<CellRange>,
    max_rows: u64,
    hidden: &[&str],
) -> StyledSheet {
    let values = values(g);
    let hidden = hidden.iter().map(|id| id.to_string()).collect();
    let value = |r, c| values.get(&(r, c));
    StyledSheet::new(g, value, selection, max_rows, "Plan", &hidden, &[])
}

pub fn write(s: &StyledSheet) -> (Vec<u8>, Written) {
    let d = tmp();
    let p = d.0.join("o.xlsx");
    let w = write_styled_sheet(&p, "Data", s, &AtomicBool::new(false))
        .expect("writes")
        .expect("not stopped");
    let bytes = std::fs::read(&p).unwrap();
    assert_eq!(w.bytes, bytes.len() as u64);
    assert_eq!(
        std::fs::read_dir(&d.0).unwrap().count(),
        1,
        "no temp file left"
    );
    (bytes, w)
}

pub fn export(g: &Grid) -> Vec<u8> {
    write(&styled(g, None, 1_000_000)).0
}

pub fn part(bytes: &[u8], name: &str) -> String {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

pub fn sheet_xml(bytes: &[u8]) -> String {
    part(bytes, "xl/worksheets/sheet1.xml")
}

/// Import a file accepting everything the preview proposes, with the header read as `header`
/// (`None`: as detected).
pub fn import(bytes: &[u8], header: Option<bool>) -> Grid {
    let d = tmp();
    let p = d.0.join("i.xlsx");
    std::fs::write(&p, bytes).unwrap();
    let (_, s, f) = read_xlsx_with_formats(&p, None, &Limits::new(100, 200_000)).expect("reads");
    let det = detect(&s);
    let c = ImportCommit {
        sheet: None,
        header: header.unwrap_or(det.header),
        columns: det
            .columns
            .iter()
            .map(|c| ImportCommitColumn {
                index: c.index,
                r#type: c.detected,
                name: c.name.clone(),
            })
            .collect(),
        date_order: det.date_order,
        decimal_sep: det.decimal_sep,
        tab_name: "x".into(),
    };
    let f = f.expect("formats are readable");
    assert_eq!(
        (f.losses.changed, f.losses.dropped, f.losses.merges),
        (0, 0, 0),
        "nothing is lost on the way back"
    );
    assert!(f.losses.rules.is_empty(), "{:?}", f.losses.rules);
    let (content, w) = convert_with_formats(&s, &c, Some(&f)).expect("converts");
    assert!(
        !w.iter().any(|w| w.code == ImportWarningCode::RulesDropped),
        "{w:?}"
    );
    Grid::from_content(&content).unwrap()
}

/// What two spellings of the same look have in common: the defaults written out, and the two
/// things XLSX cannot say (clipped text, black apart from the default text colour).
pub fn plain_spelling(g: &Grid) -> Grid {
    let mut g = g.clone();
    for c in g.cells.values_mut() {
        let s = &mut c.style;
        s.font = s.font.take().filter(|f| f != "Inter");
        s.size = s.size.filter(|z| *z != 10);
        s.v = s.v.filter(|v| *v != VAlign::Bottom);
        s.wrap = s.wrap.filter(|w| *w == Wrap::Wrap);
        s.color = s.color.take().filter(|c| c != "#000000");
    }
    g.normalise();
    g
}

/// Rules without their ids, which a file does not have. A scale cannot stop in Excel. A rule on
/// several ranges is one rule per range: a file may have to write it so.
pub fn rules_of(g: &Grid) -> Vec<CondRule> {
    let mut rules = Vec::new();
    for rule in &g.cond_formats {
        let CondTarget::Cells { ranges } = &rule.target else {
            panic!("a rule on cells")
        };
        for r in ranges {
            let mut one = rule.clone();
            one.target = CondTarget::Cells { ranges: vec![*r] };
            if let CondWhen::Formula { formula } = &mut one.when {
                let edit = Edit::Offset {
                    dr: i64::from(r.r0) - i64::from(ranges[0].r0),
                    dc: i64::from(r.c0) - i64::from(ranges[0].c0),
                };
                if let Some(moved) = shift::rewrite(formula, "", &edit) {
                    *formula = moved;
                }
            }
            rules.push(one);
        }
    }
    for r in &mut rules {
        r.id = String::new();
        r.stop &= !matches!(r.when, CondWhen::Scale { .. });
    }
    rules
}

pub fn assert_comes_back(g: &Grid, what: &str) {
    let want = plain_spelling(g);
    let bytes = export(g);
    for header in [Some(false), None] {
        let got = import(&bytes, header);
        for k in want.cells.keys().chain(got.cells.keys()) {
            assert_eq!(got.cells.get(k), want.cells.get(k), "{what}: cell {k:?}");
        }
        assert_eq!(got.merges, want.merges, "{what}");
        let sizes = |m: &std::collections::BTreeMap<u32, u32>| m.clone();
        assert_eq!(sizes(&got.col_widths), sizes(&want.col_widths), "{what}");
        assert_eq!(sizes(&got.row_heights), sizes(&want.row_heights), "{what}");
        assert_eq!(got.frozen, want.frozen, "{what}");
        assert_eq!(rules_of(&got), rules_of(&want), "{what}");
    }
}

pub fn side(style: BorderStyle, color: &str) -> Option<BorderSide> {
    Some(BorderSide {
        style,
        color: color.into(),
    })
}

/// A small report with one of everything the table "what is kept" lists.
pub fn everything() -> Grid {
    let mut g = Grid::default();
    let d = StyleAttrs::default;
    let mut title = d();
    title.b = true;
    title.size = Some(18);
    title.font = Some("Georgia".into());
    title.h = 2;
    title.v = Some(VAlign::Middle);
    title.fill = Some("#fde68a".into());
    title.borders.top = side(BorderStyle::Thick, "#112233");
    title.borders.right = side(BorderStyle::Medium, "#112233");
    put(&mut g, 0, 0, "Doanh thu", title.clone());
    put(&mut g, 0, 1, "", title);
    g.merges.push(area(0, 0, 0, 2));
    for (c, s) in [
        BorderStyle::Thin,
        BorderStyle::Medium,
        BorderStyle::Thick,
        BorderStyle::Dashed,
        BorderStyle::Dotted,
        BorderStyle::Double,
    ]
    .into_iter()
    .enumerate()
    {
        let mut st = d();
        st.borders.bottom = side(s, "#ff0000");
        st.borders.left = side(s, "#00ff00");
        put(&mut g, 1, c as u32, "", st);
    }
    let with = |f: &dyn Fn(&mut StyleAttrs)| {
        let mut s = d();
        f(&mut s);
        s
    };
    put(&mut g, 2, 0, "x", with(&|s| s.i = true));
    put(&mut g, 2, 1, "x", with(&|s| s.u = true));
    put(&mut g, 2, 2, "x", with(&|s| s.strike = true));
    put(
        &mut g,
        2,
        3,
        "x",
        with(&|s| s.color = Some("#1d4ed8".into())),
    );
    put(&mut g, 2, 4, "x", with(&|s| s.wrap = Some(Wrap::Wrap)));
    put(&mut g, 2, 5, "x", with(&|s| s.v = Some(VAlign::Top)));
    put(&mut g, 3, 0, "x", with(&|s| s.h = 1));
    put(&mut g, 3, 1, "x", with(&|s| s.h = 3));
    put(
        &mut g,
        3,
        2,
        "x",
        with(&|s| s.font = Some("Calibri".into())),
    );
    put(&mut g, 3, 3, "x", with(&|s| s.size = Some(11)));
    put(
        &mut g,
        3,
        4,
        "x",
        with(&|s| s.color = Some("#ffffff".into())),
    );
    put(
        &mut g,
        3,
        5,
        "x",
        with(&|s| s.fill = Some("#000000".into())),
    );
    g.col_widths.insert(0, 200);
    g.col_widths.insert(1, 0);
    g.col_widths.insert(9, 33);
    g.row_heights.insert(2, 40);
    g.row_heights.insert(3, 0);
    g.row_heights.insert(20, 55);
    g.frozen = StoredFrozen {
        rows: 3,
        columns: 1,
    };
    g
}

pub fn rule(id: &str, ranges: &[CellRange], when: serde_json::Value) -> CondRule {
    let scale = when["kind"] == "scale";
    let mut r = json!({ "id": id, "target": { "kind": "cells", "ranges": ranges }, "when": when });
    if !scale {
        r["style"] = json!({ "fill": "#fde2e1" });
    }
    serde_json::from_value(r).unwrap()
}

pub fn number(op: &str, a: &str, b: Option<&str>) -> serde_json::Value {
    json!({ "kind": "number", "op": op, "a": a, "b": b })
}

pub fn text(op: &str, value: &str) -> serde_json::Value {
    json!({ "kind": "text", "op": op, "value": value })
}

pub fn formula(f: &str) -> serde_json::Value {
    json!({ "kind": "formula", "formula": f })
}

pub fn every_kind(on: &[CellRange]) -> Vec<CondRule> {
    let point = |kind: &str, value: Option<&str>, color: &str| json!({ "kind": kind, "value": value, "color": color });
    let mut whens = vec![
        json!({ "kind": "empty" }),
        json!({ "kind": "not_empty" }),
        formula("=$A1>B$2"),
        json!({ "kind": "scale", "min": point("min", None, "#f8696b"),
                "max": point("max", None, "#63be7b") }),
        json!({ "kind": "scale", "min": point("number", Some("-1.5"), "#f8696b"),
                "mid": point("percentile", Some("50"), "#ffeb84"),
                "max": point("percent", Some("90"), "#63be7b") }),
    ];
    for op in ["gt", "gte", "lt", "lte", "eq", "ne"] {
        whens.push(number(op, "0.10", None));
        whens.push(number(op, "-12345678901234567890.5", None));
    }
    for op in ["between", "not_between"] {
        whens.push(number(op, "10", Some("1")));
        whens.push(number(op, "-1", Some("2.50")));
    }
    for op in [
        "contains",
        "not_contains",
        "starts_with",
        "ends_with",
        "equals",
    ] {
        for value in [
            "word",
            "a*b?~c",
            "say \"hi\" & <go>",
            "Hà Nội",
            "=1+1",
            "AND(1)",
        ] {
            whens.push(text(op, value));
        }
    }
    let rules = whens.into_iter().enumerate();
    rules.map(|(i, w)| rule(&format!("r{i}"), on, w)).collect()
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
    pub fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
    pub fn pick<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize].clone()
    }
}

pub fn random_style(r: &mut Rng) -> StyleAttrs {
    let colors = ["#ff0000", "#00ff7f", "#123456", "#ffffff", "#fde68a"];
    let line = [
        BorderStyle::Thin,
        BorderStyle::Medium,
        BorderStyle::Thick,
        BorderStyle::Dashed,
        BorderStyle::Dotted,
        BorderStyle::Double,
    ];
    let mut s = StyleAttrs {
        b: r.one_in(3),
        i: r.one_in(4),
        u: r.one_in(5),
        strike: r.one_in(6),
        h: r.below(4) as u8,
        ..StyleAttrs::default()
    };
    if r.one_in(3) {
        s.font = Some(r.pick(&["Arial", "Calibri", "Inter", "Verdana"]).into());
    }
    if r.one_in(3) {
        s.size = Some(6 + r.below(67) as u8);
    }
    if r.one_in(3) {
        s.color = Some(r.pick(&colors).into());
    }
    if r.one_in(3) {
        s.fill = Some(r.pick(&colors).into());
    }
    if r.one_in(4) {
        s.v = Some(r.pick(&[VAlign::Top, VAlign::Middle, VAlign::Bottom]));
    }
    if r.one_in(4) {
        s.wrap = Some(r.pick(&[Wrap::Wrap, Wrap::Overflow]));
    }
    for b in [
        &mut s.borders.top,
        &mut s.borders.right,
        &mut s.borders.bottom,
        &mut s.borders.left,
    ] {
        if r.one_in(5) {
            *b = side(r.pick(&line), r.pick(&colors));
        }
    }
    s
}

pub fn random_rules(r: &mut Rng) -> Vec<CondRule> {
    let mut out = Vec::new();
    for i in 0..r.below(6) {
        let on: Vec<CellRange> = (0..1 + r.below(3))
            .map(|_| {
                let (r0, c0) = (r.below(12), r.below(6));
                area(r0, c0, r0 + r.below(40), c0 + r.below(3))
            })
            .collect();
        let mut rule = r.pick(&every_kind(&on));
        rule.id = format!("r{i}");
        rule.stop = r.one_in(3);
        out.push(rule);
    }
    out
}

pub fn random_sheet(seed: u64) -> Grid {
    let r = &mut Rng(seed);
    let (rows, cols) = (2 + r.below(20), 1 + r.below(9));
    let mut g = Grid::default();
    for row in 0..rows {
        for col in 0..cols {
            let mut s = if r.one_in(2) {
                random_style(r)
            } else {
                StyleAttrs::default()
            };
            let input = match r.below(6) {
                0 => String::new(),
                1 | 2 => {
                    if r.one_in(2) {
                        s.num_fmt = Some(r.pick(&["#,##0.00", "0.000", "0.0%", "0"]).into());
                    }
                    format!("{}", f64::from(r.below(1_000_000)) / 8.0)
                }
                3 => {
                    s.num_fmt = Some(r.pick(&["dd/mm/yyyy", "yyyy-mm-dd hh:mm"]).into());
                    format!("{}", 40_000 + r.below(9_000))
                }
                4 => r.pick(&["TRUE", "FALSE"]).into(),
                _ => r.pick(&["alpha", "Đà Nẵng", "'=A1", "'00123"]).into(),
            };
            if !input.is_empty() || !s.is_default() {
                put(&mut g, row, col, &input, s);
            }
        }
    }
    for _ in 0..r.below(4) {
        let (r0, c0) = (r.below(rows), r.below(cols));
        let m = area(
            r0,
            c0,
            (r0 + r.below(4)).min(rows - 1),
            (c0 + r.below(4)).min(cols - 1),
        );
        let free = g
            .merges
            .iter()
            .all(|k| k.r1 < m.r0 || m.r1 < k.r0 || k.c1 < m.c0 || m.c1 < k.c0);
        if free && (m.r0, m.c0) != (m.r1, m.c1) {
            for (&k, cell) in &mut g.cells {
                let inside = (m.r0..=m.r1).contains(&k.0) && (m.c0..=m.c1).contains(&k.1);
                if inside && k != (m.r0, m.c0) {
                    cell.input.clear();
                }
            }
            g.merges.push(m);
        }
    }
    // Values reach the corner, so no styled cell lies outside the used area.
    put(&mut g, rows, cols, "end", StyleAttrs::default());
    for _ in 0..r.below(4) {
        g.col_widths.insert(r.below(cols), r.below(400));
        g.row_heights.insert(r.below(rows), r.below(200));
    }
    if r.one_in(2) {
        g.frozen = StoredFrozen {
            rows: r.below(3),
            columns: r.below(2),
        };
    }
    g.normalise();
    g.cond_formats = random_rules(r);
    g
}
