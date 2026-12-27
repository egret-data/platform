//! G7b B7: an XLSX export of a sheet tab looks like the tab, every cell at its own address, and
//! an import of that file gives the tab back. The HTTP tests are DB-gated on `egret_test`.

mod export_common;

use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use calamine::{Data, Reader, Xlsx};
use egret_sheets::export::styled::{write_styled_sheet, StyledSheet};
use egret_sheets::export::{ExportWarningCode, Written};
use egret_sheets::import::{
    convert_with_formats, detect, read_xlsx_with_formats, ImportCommit, ImportCommitColumn, Limits,
};
use egret_sheets::sheet::content::{Grid, GridCell, StoredFrozen, StyleAttrs};
use egret_sheets::{BorderSide, BorderStyle, Cell, CellRange, VAlign, Wrap};
use export_common::*;
use serde_json::json;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
static SEQ: AtomicU32 = AtomicU32::new(0);
fn tmp() -> Tmp {
    let p = std::env::temp_dir().join(format!(
        "egret-g7b7-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&p).unwrap();
    Tmp(p)
}

fn area(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn put(g: &mut Grid, r: u32, c: u32, input: &str, style: StyleAttrs) {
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
fn value(input: &str) -> Cell {
    if input.is_empty() {
        Cell::Null
    } else if let Some(t) = input.strip_prefix('\'') {
        Cell::S { v: t.into() }
    } else if input == "TRUE" || input == "FALSE" {
        Cell::B { v: input == "TRUE" }
    } else if input.parse::<f64>().is_ok() {
        Cell::N { v: input.into() }
    } else {
        Cell::S { v: input.into() }
    }
}

fn styled(g: &Grid, selection: Option<CellRange>, max_rows: u64) -> StyledSheet {
    let values: std::collections::HashMap<(u32, u32), Cell> =
        g.cells.iter().map(|(k, c)| (*k, value(&c.input))).collect();
    StyledSheet::new(g, |r, c| values.get(&(r, c)), selection, max_rows)
}

fn write(s: &StyledSheet) -> (Vec<u8>, Written) {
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

fn export(g: &Grid) -> Vec<u8> {
    write(&styled(g, None, 1_000_000)).0
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}
fn sheet_xml(bytes: &[u8]) -> String {
    part(bytes, "xl/worksheets/sheet1.xml")
}

/// A cell as calamine, a reader that is not ours, sees it.
fn at(bytes: &[u8], r: u32, c: u32) -> Data {
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes.to_vec())).unwrap();
    let name = book.sheet_names()[0].clone();
    let range = book.worksheet_range(&name).unwrap();
    range.get_value((r, c)).cloned().unwrap_or(Data::Empty)
}

/// Import a file accepting everything the preview proposes, with the header read as `header`
/// (`None`: as detected).
fn import(bytes: &[u8], header: Option<bool>) -> Grid {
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
    let (content, _) = convert_with_formats(&s, &c, Some(&f)).expect("converts");
    Grid::from_content(&content).unwrap()
}

/// What two spellings of the same look have in common: the defaults written out, and the two
/// things XLSX cannot say (clipped text, black apart from the default text colour).
fn plain_spelling(g: &Grid) -> Grid {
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

fn assert_comes_back(g: &Grid, what: &str) {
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
    }
}

fn side(style: BorderStyle, color: &str) -> Option<BorderSide> {
    Some(BorderSide {
        style,
        color: color.into(),
    })
}

// ── a look, there and back ──────────────────────────────────────────────────

/// A small report with one of everything the table "what is kept" lists.
fn everything() -> Grid {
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

#[test]
fn everything_kept_comes_back_equal() {
    assert_comes_back(&everything(), "everything");
}

/// The file itself, not only our reading of it.
#[test]
fn the_file_says_what_the_tab_says() {
    let bytes = export(&everything());
    let x = sheet_xml(&bytes);
    assert!(x.contains(r#"<mergeCell ref="A1:C1"/>"#), "{x}");
    assert!(
        x.contains(r#"<pane xSplit="1" ySplit="3" topLeftCell="B4""#) && x.contains("frozen"),
        "{x}"
    );
    assert!(x.contains(r#"<row r="4" "#) && x.contains(r#"hidden="1""#));
    assert!(
        x.contains(r#"<row r="3" "#) && x.contains(r#"ht="30""#),
        "40 px"
    );
    let s = part(&bytes, "xl/styles.xml");
    for want in [
        r#"<name val="Georgia"/>"#,
        r#"<fgColor rgb="FFFDE68A"/>"#,
        r#"<top style="thick"><color rgb="FF112233"/></top>"#,
        r#"<bottom style="double"><color rgb="FFFF0000"/></bottom>"#,
        r#"wrapText="1""#,
        "<strike/>",
    ] {
        assert!(s.contains(want), "{want} in {s}");
    }
}

#[test]
fn every_size_comes_back_to_the_pixel() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "x", StyleAttrs::default());
    // Up to what Excel holds: 255 characters (1,790 px) and 409.5 pt (546 px).
    for c in 0..600 {
        g.col_widths.insert(c, c.min(40) + c.saturating_sub(40) * 3);
    }
    for r in 0..=546 {
        g.row_heights.insert(r, r);
    }
    assert_comes_back(&g, "sizes");
    g.col_widths.insert(1, 2000);
    g.row_heights.insert(1, 2000);
    let back = import(&export(&g), Some(false));
    assert_eq!((back.col_widths[&1], back.row_heights[&1]), (1790, 546));
}

#[test]
fn number_formats_come_back_and_values_stay_numbers() {
    let mut g = Grid::default();
    for (r, code) in (0u32..).zip([
        "0",
        "0.00",
        "#,##0",
        "#,##0.00",
        "0.00E+00",
        "#,##0 \"₫\"",
        "\"$\"#,##0.00",
        "[$€-407] #,##0.00",
        "#,##0;[Red]-#,##0",
        "_-* #,##0.00_-;-* #,##0.00_-;_-* \"-\"??_-;_-@_-",
        "# ?/?",
        "000",
        "[h]:mm:ss",
        "0.0\" km\"",
        "@",
    ]) {
        let s = StyleAttrs {
            num_fmt: Some(code.into()),
            ..StyleAttrs::default()
        };
        put(&mut g, r, 0, "1234.5", s);
    }
    for (r, code) in (0u32..).zip([
        "yyyy-mm-dd",
        "dd/mm/yyyy",
        "d mmm yyyy",
        "dd/mm/yyyy hh:mm",
        "h:mm AM/PM",
        "m/d/yy",
    ]) {
        let s = StyleAttrs {
            num_fmt: Some(code.into()),
            ..StyleAttrs::default()
        };
        put(&mut g, r, 1, "45350.5", s);
    }
    for (r, code) in (0u32..).zip(["0%", "0.0%", "0.00%"]) {
        let s = StyleAttrs {
            num_fmt: Some(code.into()),
            ..StyleAttrs::default()
        };
        put(&mut g, r, 2, "0.125", s);
    }
    assert_comes_back(&g, "number formats");
}

/// Times are numbers in the file and in the tab that comes back, under a title or not.
#[test]
fn times_come_back() {
    for title in [false, true] {
        let mut g = Grid::default();
        let first = u32::from(title);
        for (c, code) in (0u32..).zip(["h:mm", "hh:mm:ss", "h:mm AM/PM", "[h]:mm", "mm:ss"]) {
            if title {
                put(&mut g, 0, c, "Hours", StyleAttrs::default());
            }
            for (r, v) in (first..).zip(["0.375", "0", "0.9993055555555556"]) {
                let s = StyleAttrs {
                    num_fmt: Some(code.into()),
                    ..StyleAttrs::default()
                };
                put(&mut g, r, c, v, s);
            }
        }
        if title {
            // Names of the preview's own (` (2)`) are not what the file holds.
            for c in 1..5 {
                g.cells.get_mut(&(0, c)).unwrap().input =
                    format!("Hours {}", ['b', 'c', 'd', 'e'][c as usize - 1]);
            }
        }
        let s = StyleAttrs {
            num_fmt: Some("[h]:mm".into()),
            ..StyleAttrs::default()
        };
        put(&mut g, first + 3, 3, "1.25", s);
        assert_comes_back(
            &g,
            if title {
                "times under a title"
            } else {
                "times"
            },
        );
    }
}

#[test]
fn a_number_a_date_and_a_formula_result_lead_a_merge() {
    let mut g = Grid::default();
    let fmt = |f: &str| StyleAttrs {
        num_fmt: Some(f.into()),
        b: true,
        ..StyleAttrs::default()
    };
    put(&mut g, 0, 0, "1234.5", fmt("#,##0.00"));
    put(&mut g, 2, 0, "45350", fmt("dd/mm/yyyy"));
    put(&mut g, 4, 1, "42", StyleAttrs::default()); // what `=6*7` evaluates to
    put(&mut g, 4, 0, "9", StyleAttrs::default());
    // The last row of a tall merge has a neighbour written after it.
    put(&mut g, 6, 0, "8", fmt("0"));
    put(&mut g, 8, 0, "5", fmt("0"));
    g.merges = vec![
        area(0, 0, 1, 1),
        area(2, 0, 2, 3),
        area(4, 1, 6, 2),
        area(8, 0, 8, 1),
    ];
    let bytes = export(&g);
    assert_eq!(at(&bytes, 0, 0), Data::Float(1234.5));
    assert!(matches!(at(&bytes, 2, 0), Data::DateTime(d) if d.as_f64() == 45350.0));
    assert_eq!(at(&bytes, 4, 1), Data::Float(42.0));
    assert_eq!(at(&bytes, 4, 0), Data::Float(9.0));
    assert_eq!(at(&bytes, 6, 0), Data::Float(8.0));
    assert_eq!(at(&bytes, 8, 0), Data::Float(5.0), "on the last row too");
    assert_comes_back(&g, "merge anchors");
}

/// A merge over cells that differ in style: a border belongs to its own cell.
#[test]
fn hidden_cells_of_a_merge_keep_their_own_style() {
    let mut g = Grid::default();
    let mut left = StyleAttrs::default();
    left.borders.left = side(BorderStyle::Thin, "#ff0000");
    let mut right = StyleAttrs::default();
    right.borders.right = side(BorderStyle::Double, "#0000ff");
    put(&mut g, 0, 0, "7", left.clone());
    put(&mut g, 0, 1, "", right.clone());
    put(&mut g, 2, 0, "", left);
    put(&mut g, 2, 1, "", right);
    put(&mut g, 3, 1, "8", StyleAttrs::default());
    g.merges = vec![area(0, 0, 2, 1)];
    assert_comes_back(&g, "merge styles");
}

#[test]
fn text_that_looks_like_a_formula_stays_text() {
    let mut g = Grid::default();
    for (r, s) in (0u32..).zip([
        "'=1+1",
        "'00123",
        "'+84 90",
        "'@x",
        "'-",
        "'TRUE!",
        "' two  spaces ",
        "'a\nb",
        "'<&>\"",
    ]) {
        put(
            &mut g,
            r,
            0,
            s,
            StyleAttrs {
                b: true,
                ..StyleAttrs::default()
            },
        );
    }
    let bytes = export(&g);
    assert_eq!(at(&bytes, 0, 0), Data::String("=1+1".into()));
    assert_eq!(at(&bytes, 1, 0), Data::String("00123".into()));
    assert!(!sheet_xml(&bytes).contains("<f>"));
    let back = import(&bytes, Some(false));
    for (k, c) in &g.cells {
        assert_eq!(value(&back.cells[k].input), value(&c.input), "{k:?}");
    }
}

/// A sheet number is a double: 17 digits of one is still that number. More digits than a double
/// holds came from a source and stay exact, as text.
#[test]
fn long_numbers_are_exact() {
    let g = {
        let mut g = Grid::default();
        put(&mut g, 0, 0, "0.30000000000000004", StyleAttrs::default());
        put(
            &mut g,
            1,
            0,
            "12345678901234567890.12",
            StyleAttrs::default(),
        );
        g
    };
    let bytes = export(&g);
    assert_eq!(at(&bytes, 0, 0), Data::Float(0.1 + 0.2));
    assert_eq!(
        at(&bytes, 1, 0),
        Data::String("12345678901234567890.12".into())
    );
}

// ── many sheets ─────────────────────────────────────────────────────────────

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
    fn pick<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize].clone()
    }
}

fn random_style(r: &mut Rng) -> StyleAttrs {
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

fn random_sheet(seed: u64) -> Grid {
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
    g
}

#[test]
fn two_hundred_random_sheets_come_back_equal() {
    for seed in 0..200 {
        assert_comes_back(&random_sheet(seed), &format!("seed {seed}"));
    }
}

// ── limits ──────────────────────────────────────────────────────────────────

#[test]
fn merges_past_200k_cells_are_dropped_with_a_notice() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "x", StyleAttrs::default());
    // 100,000 + 99,998 + 4 cells: the third would pass the limit, the fourth still fits.
    g.merges = vec![
        area(0, 0, 99_999, 0),
        area(0, 1, 49_998, 2),
        area(0, 3, 1, 4),
        area(0, 5, 0, 6),
    ];
    let s = styled(&g, None, 1_000_000);
    assert_eq!(s.merges, [g.merges[0], g.merges[1], g.merges[3]]);
    let (bytes, w) = write(&s);
    let x = sheet_xml(&bytes);
    assert_eq!(x.matches("<mergeCell ").count(), 3);
    assert_eq!(w.warnings.len(), 1);
    assert_eq!(w.warnings[0].code, ExportWarningCode::MergesNotExported);
    assert_eq!(
        w.warnings[0].message(),
        "1 merged area was left out of the file."
    );
}

#[test]
fn the_row_cap_cuts_cells_merges_and_heights() {
    let mut g = Grid::default();
    for r in 0..6 {
        put(&mut g, r, 0, &r.to_string(), StyleAttrs::default());
    }
    g.merges = vec![area(0, 1, 1, 1), area(2, 1, 4, 1)];
    g.row_heights.insert(1, 50);
    g.row_heights.insert(5, 50);
    let s = styled(&g, None, 3);
    assert!(s.truncated);
    assert_eq!(s.rows, 3);
    assert_eq!(s.cells.last().map(|c| c.0), Some(2));
    assert_eq!(s.merges, [area(0, 1, 1, 1)]);
    assert_eq!(s.merges_left_out, 1);
    assert_eq!(s.row_heights.keys().copied().collect::<Vec<_>>(), [1]);
}

#[test]
fn a_selection_takes_only_its_own_part() {
    let mut g = Grid::default();
    for r in 0..6 {
        for c in 0..6 {
            put(
                &mut g,
                r,
                c,
                &format!("{}", r * 10 + c),
                StyleAttrs::default(),
            );
        }
    }
    g.cells.get_mut(&(2, 3)).unwrap().input.clear();
    g.cells.get_mut(&(0, 1)).unwrap().input.clear();
    g.cells.get_mut(&(3, 5)).unwrap().input.clear();
    // Inside, outside, and across the edge of C3:E5.
    g.merges = vec![area(0, 0, 0, 1), area(2, 2, 2, 3), area(3, 4, 3, 5)];
    g.col_widths.insert(2, 77);
    g.col_widths.insert(5, 88);
    g.frozen = StoredFrozen {
        rows: 1,
        columns: 3,
    };
    let s = styled(&g, Some(area(2, 2, 4, 4)), 1_000_000);
    assert_eq!((s.rows, s.columns), (3, 3));
    assert_eq!(s.merges, [area(2, 2, 2, 3)]);
    assert_eq!(s.merges_left_out, 1, "only the one across the edge");
    assert_eq!(s.col_widths.keys().copied().collect::<Vec<_>>(), [2, 3, 4]);
    assert_eq!(s.frozen, (0, 3), "row 1 is not in the file");
    let (bytes, _) = write(&s);
    assert_eq!(at(&bytes, 2, 2), Data::Float(22.0), "C3 is still C3");
    assert_eq!(at(&bytes, 0, 0), Data::Empty);
    assert_eq!(at(&bytes, 4, 4), Data::Float(44.0));
    // Nothing outside C3:E5 is in the file, neither a cell nor a column's width.
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes.clone())).unwrap();
    let name = book.sheet_names()[0].clone();
    let mut cells = book.worksheet_cells_reader(&name).unwrap();
    let mut seen = Vec::new();
    while let Some(c) = cells.next_cell().unwrap() {
        seen.push(c.get_position());
    }
    // D3 is hidden under its merge and has no style: there is nothing to write.
    let want: Vec<(u32, u32)> = (2..=4)
        .flat_map(|r| (2..=4).map(move |c| (r, c)))
        .filter(|&k| k != (2, 3))
        .collect();
    assert_eq!(seen, want);
    let xml = sheet_xml(&bytes);
    let cols: Vec<(u32, u32)> = xml
        .split("<col ")
        .skip(1)
        .map(|c| {
            let n = |key: &str| {
                let v = c.split_once(&format!("{key}=\"")).unwrap().1;
                v.split('"').next().unwrap().parse().unwrap()
            };
            (n("min"), n("max"))
        })
        .collect();
    assert!(!cols.is_empty(), "{xml}");
    assert!(cols.iter().all(|&(a, b)| a >= 3 && b <= 5), "{cols:?}");
}

/// The labels of a pivot's date group. Excel's calendar is a day off before March 1900, so those
/// stay text; a format the author gave the label wins over the plain date format.
#[test]
fn dates_of_a_pivot_are_excels_from_march_1900() {
    let days = ["1900-01-01", "1900-02-28", "1900-03-01", "2026-12-27"];
    let mut g = Grid::default();
    for r in 0..4 {
        put(&mut g, r, 0, "", StyleAttrs::default());
    }
    let own = StyleAttrs {
        num_fmt: Some("mmm yyyy".into()),
        ..StyleAttrs::default()
    };
    put(&mut g, 4, 0, "", own);
    let values: Vec<Cell> = days
        .iter()
        .chain([&days[3]])
        .map(|v| Cell::D { v: v.to_string() })
        .collect();
    let s = StyledSheet::new(&g, |r, _| values.get(r as usize), None, 10);
    let bytes = write(&s).0;
    for (r, day) in (0..2).zip(days) {
        assert_eq!(at(&bytes, r, 0), Data::String(day.into()));
    }
    let xml = sheet_xml(&bytes);
    assert!(xml.contains("<v>61</v>"), "{xml}");
    assert_eq!(xml.matches("<v>46383</v>").count(), 2, "{xml}");
    let styles = part(&bytes, "xl/styles.xml");
    assert!(styles.contains(r#"formatCode="mmm yyyy""#), "{styles}");
    assert!(styles.contains(r#"formatCode="yyyy-mm-dd""#), "{styles}");
}

#[test]
fn a_stop_ends_the_writing() {
    let d = tmp();
    let s = styled(&everything(), None, 1_000_000);
    let out = write_styled_sheet(&d.0.join("o.xlsx"), "S", &s, &AtomicBool::new(true)).unwrap();
    assert_eq!(out, None);
    assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 0);
}

#[test]
fn an_empty_tab_is_an_empty_workbook() {
    let (bytes, w) = write(&styled(&Grid::default(), None, 10));
    assert_eq!((w.rows, w.warnings.len()), (0, 0));
    assert_eq!(at(&bytes, 0, 0), Data::Empty);
}

// ── through the export job ──────────────────────────────────────────────────

async fn formatted_tab(f: &Fixture) -> uuid::Uuid {
    let wb = f
        .workbook("Plan", vec![Fixture::sheet_tab("s1", "Budget")])
        .await;
    f.ops(
        wb,
        "s1",
        json!([
            { "op": "set_range", "r": 0, "c": 0, "inputs": [["1234.5", "x"], ["=A1*2", ""]] },
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
              "style": { "num_fmt": "#,##0.00", "b": true, "fill": "#FDE68A" } },
            { "op": "merge", "range": { "r0": 1, "c0": 0, "r1": 1, "c1": 1 }, "mode": "all" },
            { "op": "set_range", "r": 3, "c": 2, "inputs": [["=A2+1"]] },
        ]),
    )
    .await;
    wb
}

async fn xlsx(
    f: &Fixture,
    wb: uuid::Uuid,
    body: serde_json::Value,
) -> (serde_json::Value, Vec<u8>) {
    let id = f.start_ok(wb, "s1", &f.a_tok, body).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    let bytes = f.file(wb, id, &f.a_tok).await.bytes.to_vec();
    (done, bytes)
}

/// Changed on purpose from S4: no row of column letters, and a selection is not moved to A1.
#[tokio::test]
async fn styled_export_keeps_addresses() {
    let f = fixture().await;
    let wb = formatted_tab(&f).await;
    let (done, bytes) = xlsx(&f, wb, json!({ "format": "xlsx", "scope": "tab" })).await;
    assert_eq!(done["rows_written"], 4);
    assert!(done.get("warnings").is_none(), "{done}");
    assert_eq!(at(&bytes, 0, 0), Data::Float(1234.5), "A1 is A1");
    assert_eq!(at(&bytes, 1, 0), Data::Float(2469.0), "a formula's value");
    assert_eq!(at(&bytes, 3, 2), Data::Float(2470.0));
    let g = import(&bytes, Some(false));
    assert_eq!(g.merges, [area(1, 0, 1, 1)]);
    let a2 = &g.cells[&(1, 0)].style;
    assert!(a2.b && a2.fill.as_deref() == Some("#fde68a"));
    assert_eq!(a2.num_fmt.as_deref(), Some("#,##0.00"));

    let (done, bytes) = xlsx(
        &f,
        wb,
        json!({ "format": "xlsx", "scope": "selection",
                "selection": { "r0": 1, "c0": 1, "r1": 3, "c1": 2 } }),
    )
    .await;
    assert_eq!(done["rows_written"], 3);
    assert_eq!(at(&bytes, 3, 2), Data::Float(2470.0), "C4 is still C4");
    assert_eq!(at(&bytes, 0, 0), Data::Empty);
    assert_eq!(done["warnings"][0]["code"], "merges_not_exported", "{done}");
    assert_eq!(done["warnings"][0]["count"], 1);
}

#[tokio::test]
async fn a_csv_of_a_formatted_tab_says_formats_are_not_in_it() {
    let f = fixture().await;
    let wb = formatted_tab(&f).await;
    let (done, bytes) = xlsx(&f, wb, json!({ "format": "csv", "scope": "tab" })).await;
    assert_eq!(
        csv_lines(&bytes),
        ["A,B,C", "1234.5,x,", "2469,,", ",,", ",,2470"],
        "the file is what it was"
    );
    assert_eq!(
        done["warnings"],
        json!([{ "code": "formats_not_in_csv", "count": null,
                 "message": "CSV files hold values only; formatting is not included." }])
    );
    // Cells without a format: nothing to say.
    let (done, _) = xlsx(
        &f,
        wb,
        json!({ "format": "csv", "scope": "selection",
                "selection": { "r0": 3, "c0": 2, "r1": 3, "c1": 2 } }),
    )
    .await;
    assert!(done.get("warnings").is_none(), "{done}");
}

#[tokio::test]
async fn the_row_cap_applies_to_a_styled_export() {
    let f = fixture().await;
    let wb = formatted_tab(&f).await;
    f.set_export_max_rows(2).await;
    let (done, bytes) = xlsx(&f, wb, json!({ "format": "xlsx", "scope": "tab" })).await;
    assert_eq!(done["rows_written"], 2);
    assert_eq!(done["truncated"], true);
    assert_eq!(at(&bytes, 1, 0), Data::Float(2469.0));
    assert_eq!(at(&bytes, 3, 2), Data::Empty);
}

/// Until rules are written to files (B7), a file says that it leaves them out, with a count only.
#[tokio::test]
async fn a_file_says_that_rules_and_alternating_colours_are_not_in_it() {
    let f = fixture().await;
    let wb = formatted_tab(&f).await;
    let range = json!({ "r0": 0, "c0": 0, "r1": 1, "c1": 0 });
    f.ops(
        wb,
        "s1",
        json!([
            { "op": "cond_insert", "at": 0, "rule": { "id": "a", "style": { "fill": "#fde2e1" },
              "target": { "kind": "cells", "ranges": [range] },
              "when": { "kind": "number", "op": "gt", "a": "48151623" } } },
            { "op": "band_set", "band": { "id": "b", "range": range, "first": "#ffffff",
              "second": "#f3f4f6" } },
        ]),
    )
    .await;
    let notice = |done: &serde_json::Value| {
        let list = done["warnings"].as_array().cloned().unwrap_or_default();
        list.into_iter().find(|w| w["code"] == "rules_not_exported")
    };
    for format in ["xlsx", "csv"] {
        let (done, _) = xlsx(&f, wb, json!({ "format": format, "scope": "tab" })).await;
        let w = notice(&done).unwrap_or_else(|| panic!("{format}: {done}"));
        assert_eq!(w["count"], 2);
        assert!(!w.to_string().contains("48151623"), "{w}");
        // A part without them.
        let body = json!({ "format": format, "scope": "selection",
                           "selection": { "r0": 3, "c0": 2, "r1": 3, "c1": 2 } });
        let (done, _) = xlsx(&f, wb, body).await;
        assert_eq!(notice(&done), None, "{format}: {done}");
    }
}
