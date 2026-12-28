//! G7b B7: an XLSX export of a sheet tab looks like the tab, every cell at its own address, and
//! an import of that file gives the tab back. The HTTP tests are DB-gated on `egret_test`.

mod export_common;
mod xlsx_common;

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use calamine::{Data, Reader, Xlsx};
use egret_sheets::export::styled::{write_styled_sheet, StyledSheet};
use egret_sheets::export::ExportWarningCode;
use egret_sheets::sheet::content::{Grid, StoredFrozen, StyleAttrs};
use egret_sheets::{Banding, BorderStyle, Cell, CellRange, CondWhen};
use export_common::*;
use serde_json::json;
use xlsx_common::*;

/// A cell as calamine, a reader that is not ours, sees it.
fn at(bytes: &[u8], r: u32, c: u32) -> Data {
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes.to_vec())).unwrap();
    let name = book.sheet_names()[0].clone();
    let range = book.worksheet_range(&name).unwrap();
    range.get_value((r, c)).cloned().unwrap_or(Data::Empty)
}

// ── a look, there and back ──────────────────────────────────────────────────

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
    let s = StyledSheet::new(
        &g,
        |r, _| values.get(r as usize),
        None,
        10,
        "Plan",
        &Default::default(),
        &[],
    );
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

/// A CSV has no colours; an XLSX has both, the alternating ones as fills.
#[tokio::test]
async fn an_xlsx_has_the_rules_and_a_csv_says_it_has_not() {
    let f = fixture().await;
    let wb = formatted_tab(&f).await;
    let range = json!({ "r0": 0, "c0": 0, "r1": 3, "c1": 0 });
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
    let (done, _) = xlsx(&f, wb, json!({ "format": "csv", "scope": "tab" })).await;
    let w = notice(&done).unwrap_or_else(|| panic!("{done}"));
    assert_eq!(w["count"], 2);
    assert!(!w.to_string().contains("48151623"), "{w}");
    // A part without them.
    let body = json!({ "format": "csv", "scope": "selection",
                       "selection": { "r0": 3, "c0": 2, "r1": 3, "c1": 2 } });
    assert_eq!(notice(&xlsx(&f, wb, body).await.0), None);

    let (done, bytes) = xlsx(&f, wb, json!({ "format": "xlsx", "scope": "tab" })).await;
    assert!(done.get("warnings").is_none(), "{done}");
    let g = import(&bytes, Some(false));
    assert_eq!(g.cond_formats.len(), 1);
    assert_eq!(g.cells[&(3, 0)].style.fill.as_deref(), Some("#f3f4f6"));
    assert_eq!(g.cells[&(0, 0)].style.fill.as_deref(), Some("#fde68a"));
}

// ── rules and alternating colours ───────────────────────────────────────────

/// Numbers in A1:A9, words in B1:B9, C with a header, gaps and an error.
fn values() -> Grid {
    let mut g = Grid::default();
    for r in 0..9 {
        put(&mut g, r, 0, &r.to_string(), StyleAttrs::default());
        put(&mut g, r, 1, &format!("'word {r}"), StyleAttrs::default());
    }
    put(&mut g, 0, 2, "Amount", StyleAttrs::default());
    put(&mut g, 3, 2, "7", StyleAttrs::default());
    g
}

/// Every kind of rule, on cells of every type, comes back as the rule it was: also where the file
/// needs a formula to colour the same cells.
#[test]
fn every_kind_of_rule_comes_back() {
    for on in [
        vec![area(0, 0, 8, 0)],
        vec![area(0, 1, 8, 1)],
        vec![area(0, 2, 99, 2)],
        vec![area(2, 0, 5, 1), area(30, 4, 30, 4)],
    ] {
        for rules in every_kind(&on).chunks(10) {
            let mut g = values();
            g.cond_formats = rules.to_vec();
            assert_comes_back(&g, &format!("{on:?}"));
        }
    }
}

#[test]
fn rule_order_and_stop_survive() {
    let mut g = values();
    let (a, b) = (area(0, 0, 8, 0), area(0, 1, 8, 1));
    // The first and the last share a range, which the file groups.
    let mut rules = vec![
        rule("one", &[a], number("gt", "1", None)),
        rule("two", &[a, b], number("gt", "2", None)),
        rule("three", &[a], number("gt", "3", None)),
    ];
    rules[1].stop = true;
    let style = json!({ "b": true, "i": true, "u": true, "strike": true, "color": "#000000" });
    rules[2].style = Some(serde_json::from_value(style).unwrap());
    g.cond_formats = rules;
    assert_comes_back(&g, "order");
    let xml = sheet_xml(&export(&g));
    let priority = |n: &str| {
        let i = xml.find(&format!("<formula>{n}</formula>")).unwrap();
        let from = xml[..i].rfind("<cfRule").unwrap();
        xml[from..i].to_string()
    };
    assert!(priority("1").contains(r#"priority="1""#), "{xml}");
    assert!(xml.contains(r#"priority="2" stopIfTrue="1""#), "{xml}");
    assert!(priority("3").contains(r#"priority="3""#), "{xml}");
    assert_eq!(xml.matches("stopIfTrue").count(), 1);
}

#[test]
fn rules_use_excel_function_names() {
    let mut g = values();
    let on = [area(0, 0, 8, 0)];
    let f = r#"=ifs(A1>1,TRUE,textjoin("",TRUE,"ifs(1)")="x",TRUE)"#;
    g.cond_formats = vec![
        rule("a", &on, formula(f)),
        rule("b", &on, formula("=A1=_xlfn.XLOOKUP(1,A:A,A:A)")),
        rule(
            "c",
            &on,
            formula("=SUM(Plan!A1,'plan'!B1:B2)>MAXIFS(A:A,A:A,1)"),
        ),
    ];
    let xml = sheet_xml(&export(&g));
    for want in [
        r#"<formula>_xlfn.IFS(A1&gt;1,TRUE,_xlfn.TEXTJOIN("",TRUE,"ifs(1)")="x",TRUE)</formula>"#,
        "<formula>A1=_xlfn.XLOOKUP(1,A:A,A:A)</formula>",
        // The worksheet of a file can have another name than the tab.
        "<formula>SUM(A1,B1:B2)&gt;_xlfn.MAXIFS(A:A,A:A,1)</formula>",
    ] {
        assert!(xml.contains(want), "{want} in {xml}");
    }
    let back = import(&export(&g), Some(false));
    let CondWhen::Formula { formula } = &back.cond_formats[1].when else {
        panic!("a formula")
    };
    assert_eq!(formula, "=A1=XLOOKUP(1,A:A,A:A)");
}

/// Excel's own number rule takes a header for a large number and a blank for 0.
#[test]
fn a_rule_colours_no_cell_in_excel_that_it_leaves_alone_here() {
    let written = |on: CellRange, when: serde_json::Value| {
        let mut g = values();
        g.cond_formats = vec![rule("a", &[on], when)];
        let xml = sheet_xml(&export(&g));
        let from = xml.find("<cfRule").unwrap();
        xml[from..].contains(r#"type="expression""#)
    };
    let (numbers, words, mixed) = (area(0, 0, 8, 0), area(0, 1, 8, 1), area(0, 2, 8, 2));
    let below = area(0, 0, 20, 0);
    for (on, when, guarded) in [
        (numbers, number("gt", "5", None), false),
        (numbers, number("lt", "5", None), false),
        (mixed, number("gt", "5", None), true),
        (words, number("not_between", "1", Some("2")), true),
        (words, number("lt", "5", None), false),
        (below, number("gt", "5", None), false),
        (below, number("lt", "5", None), true),
        (below, number("between", "3", Some("-3")), true),
        (below, number("eq", "0.0", None), true),
        (below, number("ne", "0", None), false),
        (words, text("contains", "5"), false),
        (numbers, text("contains", "5"), true),
        (words, text("not_contains", "5"), false),
        (mixed, text("not_contains", "5"), true),
        (mixed, text("equals", "5"), false),
    ] {
        assert_eq!(written(on, when.clone()), guarded, "{when} on {on:?}");
    }
    let mut g = values();
    g.cond_formats = vec![rule("a", &[mixed], number("gt", "5", None))];
    let xml = sheet_xml(&export(&g));
    assert!(
        xml.contains("<formula>AND(ISNUMBER(C1),C1&gt;5)</formula>"),
        "{xml}"
    );
}

/// The formulas of the rules in the file, in order; Excel's own forms as `-`.
fn formulas_written(s: &StyledSheet) -> Vec<String> {
    let xml = sheet_xml(&write(s).0);
    // The file groups them by range.
    let mut rules: Vec<&str> = xml.split("<cfRule ").skip(1).collect();
    rules.sort_by_key(|r| {
        let n = r.split("priority=\"").nth(1).unwrap();
        n.split('"').next().unwrap().parse::<u32>().unwrap()
    });
    rules
        .into_iter()
        .map(|r| match r.starts_with(r#"type="expression""#) {
            true => {
                let f = r.split("<formula>").nth(1).unwrap();
                let f = f.split("</formula>").next().unwrap();
                f.replace("&lt;", "<").replace("&gt;", ">")
            }
            false => "-".into(),
        })
        .collect()
}

/// A column of `inputs` with one rule on it.
fn column(inputs: &[&str], when: serde_json::Value) -> Grid {
    let mut g = Grid::default();
    for (r, input) in (0u32..).zip(inputs) {
        put(&mut g, r, 0, input, StyleAttrs::default());
    }
    let last = inputs.len() as u32 - 1;
    g.cond_formats = vec![rule("a", &[area(0, 0, last, 0)], when)];
    g
}

/// `=IF(A1="","",A1*2)` shows nothing, and the file has a blank cell there: Excel takes it for 0.
#[test]
fn a_formula_that_gives_an_empty_text_is_a_blank_cell_for_a_rule() {
    let written = |when| formulas_written(&styled(&column(&["5", "'", "7"], when), None, 100));
    assert_eq!(
        written(number("lt", "100", None)),
        ["AND(ISNUMBER(A1),A1<100)"]
    );
    assert_eq!(written(number("gt", "100", None)), ["-"]);
    // It holds no "x" here either.
    let g = column(&["'a", "'", "'b"], text("not_contains", "x"));
    assert_eq!(formulas_written(&styled(&g, None, 100)), ["-"]);
}

/// Excel's own "blank" is `LEN(TRIM(A1))=0`.
#[test]
fn a_cell_with_only_spaces_is_not_empty_in_the_file_either() {
    for (kind, formula) in [("empty", "LEN(A1)=0"), ("not_empty", "LEN(A1)>0")] {
        let when = json!({ "kind": kind });
        let g = column(&["5", "'  ", "7"], when.clone());
        assert_eq!(formulas_written(&styled(&g, None, 100)), [formula]);
        assert_eq!(rules_of(&import(&export(&g), None)), rules_of(&g));
        // An error is text in the file, which is not empty.
        for other in ["'a b", "'", "#N/A"] {
            let g = column(&["5", other, "7"], when.clone());
            assert_eq!(formulas_written(&styled(&g, None, 100)), ["-"], "{other}");
        }
    }
}

/// An error is written as text, and Egret's text and number rules match none.
#[test]
fn an_error_is_no_text_for_a_rule_in_the_file() {
    let written = |when| formulas_written(&styled(&column(&["#DIV/0!", "'a"], when), None, 100));
    let not_error = r##"AND(ISTEXT(A1),LEFT(A1)<>"#",ISERROR(SEARCH("5",A1)))"##;
    assert_eq!(written(text("not_contains", "5")), [not_error]);
    assert_eq!(written(number("gt", "5", None)), ["AND(ISNUMBER(A1),A1>5)"]);
    let mut g = column(&["#DIV/0!", "'a"], text("contains", "a"));
    g.cond_formats.extend(
        ["not_contains", "starts_with", "ends_with"]
            .map(|op| rule(op, &[area(0, 0, 1, 0)], text(op, "a"))),
    );
    let bytes = export(&g);
    assert_eq!(rules_of(&import(&bytes, Some(false))), rules_of(&g));
}

/// Programs differ in the cell a formula is written for when the first range is not the top left
/// one: each range then has a rule of its own.
#[test]
fn a_rule_on_scattered_ranges_is_the_same_rule_in_every_program() {
    let on = [area(8, 0, 13, 2), area(3, 1, 5, 1), area(3, 4, 3, 4)];
    let mut g = values();
    put(&mut g, 8, 2, "' ", StyleAttrs::default());
    g.cond_formats = vec![
        rule("a", &on, formula("=A9>$B$1")),
        rule("b", &on, json!({ "kind": "empty" })),
        rule("c", &on, number("gt", "5", None)),
        rule("d", &[on[1], on[0]], formula("=B4>1")),
        rule("e", &[on[1], on[2]], formula("=B4>1")),
    ];
    g.cond_formats[0].stop = true;
    let s = styled(&g, None, 1_000);
    assert_eq!(
        formulas_written(&s),
        [
            "A9>$B$1",
            "B4>$B$1",
            "E4>$B$1",
            "LEN(A9)=0",
            "-",
            "-",
            "AND(ISNUMBER(A9),A9>5)",
            "AND(ISNUMBER(B4),B4>5)",
            "-",
            "B4>1",
            "A9>1",
            "B4>1",
        ]
    );
    assert!(s.rules[..3].iter().all(|r| r.stop) && !s.rules[3].stop);
    assert_eq!(rules_of(&import(&export(&g), None)), rules_of(&g));
}

/// The tab's rules colour nothing under a connected table, whose rows are there in the file.
#[test]
fn a_rule_leaves_the_cells_of_a_table_alone() {
    let ranges = |s: &StyledSheet| -> Vec<Vec<CellRange>> {
        s.rules.iter().map(|r| r.ranges.clone()).collect()
    };
    let empty = || json!({ "kind": "empty" });
    let mut g = values();
    g.cond_formats = vec![rule("a", &[area(0, 0, 4, 1)], empty())];
    let table = area(2, 0, 90, 5);
    assert_eq!(ranges(&styled_over(&g, &[table])), [[area(0, 0, 1, 1)]]);
    // In the middle, with a formula that keeps to its own row.
    g.cond_formats = vec![rule("a", &[area(1, 0, 8, 4)], formula("=$A2>1"))];
    let s = styled_over(&g, &[area(3, 1, 4, 2)]);
    assert_eq!(
        ranges(&s),
        [[
            area(1, 0, 2, 4),
            area(3, 0, 4, 0),
            area(3, 3, 4, 4),
            area(5, 0, 8, 4)
        ]]
    );
    assert_eq!(formulas_written(&s), ["$A2>1"]);
    // At the corner, where the first piece is not where the rule began.
    g.cond_formats = vec![rule("a", &[area(1, 0, 8, 4)], formula("=$F2>1"))];
    let s = styled_over(&g, &[area(1, 0, 4, 2)]);
    assert_eq!(ranges(&s), [[area(1, 3, 4, 4)], [area(5, 0, 8, 4)]]);
    assert_eq!(formulas_written(&s), ["$F2>1", "$F6>1"]);
    // One that reads a cell of the table: blank on the tab, not in the file.
    let s = styled_over(&g, &[area(2, 5, 3, 6)]);
    assert_eq!((s.rules.len(), s.rules_left_out), (0, 1));
    let s = styled_over(&g, &[area(9, 5, 12, 6)]);
    assert_eq!((s.rules.len(), s.rules_left_out), (1, 0));
    // Wholly under it: nothing to colour, nothing to tell.
    let s = styled_over(&g, &[area(0, 0, 50, 9)]);
    assert_eq!((s.rules.len(), s.rules_left_out), (0, 0));
    // In more pieces than a rule may have.
    let many: Vec<_> = (0..8).map(|i| area(2 + i * 3, 1, 2 + i * 3, 1)).collect();
    g.cond_formats = vec![rule("a", &[area(0, 0, 90, 4)], empty())];
    let s = styled_over(&g, &many);
    assert_eq!((s.rules.len(), s.rules_left_out), (0, 1));
    // Those that colour filled cells leave them alone too.
    g.cond_formats = vec![
        rule("a", &[area(0, 0, 4, 1)], number("lt", "5", None)),
        rule("b", &[area(0, 0, 4, 1)], json!({ "kind": "not_empty" })),
    ];
    let s = styled_over(&g, &[table]);
    assert_eq!(ranges(&s), [[area(0, 0, 1, 1)], [area(0, 0, 1, 1)]]);
}

/// Alternating colours too, and a typed cell that a table was put over is not in the file.
#[test]
fn a_table_covers_the_colours_and_cells_under_it() {
    let mut g = Grid::default();
    put(&mut g, 3, 1, "under", StyleAttrs::default());
    put(&mut g, 0, 0, "own", StyleAttrs::default());
    g.banding = vec![band(area(1, 0, 4, 3), None)];
    let s = styled_over(&g, &[area(2, 1, 9, 5)]);
    let at: Vec<(u32, u32)> = s.cells.iter().map(|c| (c.0, c.1)).collect();
    let row = |r| (0..4).map(move |c| (r, c));
    let want: Vec<_> = std::iter::once((0, 0))
        .chain(row(1))
        .chain([(2, 0), (3, 0), (4, 0)])
        .collect();
    assert_eq!(at, want);
    assert_eq!(s.rows, 5, "the rows of the table are not the sheet's own");
    assert_eq!(s.columns, 6, "its columns have their width");
}

/// The most rules and ranges on the most cells: no range looks at its cells one by one.
#[test]
fn many_rules_on_a_large_sheet_are_ready_in_time() {
    let mut g = Grid::default();
    for i in 0..200_000 {
        put(&mut g, i / 20, i % 20, "5", StyleAttrs::default());
    }
    let on: Vec<_> = (0..20).map(|i| area(i, 0, 9_999, 19)).collect();
    g.cond_formats = (0..100)
        .map(|i| rule(&format!("r{i}"), &on, text("contains", "x")))
        .collect();
    let plain = Grid {
        cond_formats: Vec::new(),
        ..g.clone()
    };
    let time = |g: &Grid| {
        let at = std::time::Instant::now();
        let s = styled(g, None, 1_000_000);
        (at.elapsed(), s.rules.len())
    };
    let (without, _) = time(&plain);
    let (with, n) = time(&g);
    assert_eq!(n, 100);
    assert!(with < without * 3, "{with:?}, {without:?} without rules");
}

/// The checks do not count toward the 255 characters a rule may have.
#[test]
fn a_long_rule_comes_back() {
    let on = [area(0, 0, 8, 2)];
    let mut g = values();
    put(&mut g, 4, 2, "#N/A", StyleAttrs::default());
    let rules = |op: &str| {
        [
            "x".repeat(255),
            "\"".repeat(255),
            "ữ&".repeat(127),
            "ữ".repeat(255),
            "*".repeat(127),
        ]
        .map(|v| rule(op, &on, text(op, &v)))
    };
    let ops = [
        "contains",
        "not_contains",
        "starts_with",
        "ends_with",
        "equals",
    ];
    for op in ops {
        g.cond_formats = rules(op).to_vec();
        let back = import(&export(&g), Some(false));
        assert_eq!(rules_of(&back), rules_of(&g), "{op}");
    }
    // Excel takes at most 255 characters in one text of a formula: `*` is two of them.
    for (op, value, left_out) in [
        ("contains", "*".repeat(128), 1),
        ("starts_with", "*".repeat(128), 0),
        ("equals", "😀".repeat(128), 1),
    ] {
        g.cond_formats = vec![rule(op, &on, text(op, &value))];
        assert_eq!(styled(&g, None, 100).rules_left_out, left_out, "{op}");
    }
}

/// `*`, `?` and `~` are ordinary characters here and special in Excel's SEARCH.
#[test]
fn a_rules_text_is_no_pattern_in_excel() {
    let mut g = values();
    g.cond_formats = vec![rule("a", &[area(0, 1, 8, 1)], text("contains", "a*b?~"))];
    let xml = sheet_xml(&export(&g));
    assert!(xml.contains(r#"SEARCH("a~*b~?~~",B1)"#), "{xml}");
}

/// A pivot's date is a number for a rule, and a real date in the file: the same rule fits both.
#[test]
fn a_number_rule_on_dates_is_excels_own() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "", StyleAttrs::default());
    g.cond_formats = vec![rule("a", &[area(0, 0, 0, 0)], number("gt", "45000", None))];
    let day = Cell::D {
        v: "2026-12-27".into(),
    };
    let of = |v: &Cell| {
        let hidden = Default::default();
        let s = StyledSheet::new(&g, |_, _| Some(v), None, 10, "Plan", &hidden, &[]);
        sheet_xml(&write(&s).0)
    };
    let xml = of(&day);
    assert!(xml.contains("<v>46383</v>"), "{xml}");
    assert!(xml.contains(r#"type="cellIs""#), "{xml}");
    // These are numbers here and text in the file.
    let v = "2026-12-27T10:00:00Z".to_string();
    let early = Cell::D {
        v: "1900-01-01".into(),
    };
    let long = Cell::N {
        v: "12345678901234567890.12".into(),
    };
    for v in [Cell::Ts { v }, early, long] {
        let xml = of(&v);
        assert!(
            xml.contains("AND(ISNUMBER(A1),A1&gt;45000)"),
            "{v:?}: {xml}"
        );
    }
}

#[test]
fn a_rule_that_cannot_be_the_same_in_the_file_is_left_out_and_counted() {
    let mut g = values();
    let on = [area(2, 0, 8, 1)];
    let ends = json!({ "kind": "scale", "min": { "kind": "min", "color": "#f8696b" },
                       "max": { "kind": "max", "color": "#63be7b" } });
    let fixed = json!({ "kind": "scale", "min": { "kind": "number", "value": "1", "color": "#f8696b" },
                        "max": { "kind": "number", "value": "9", "color": "#63be7b" } });
    let mut off = rule("off", &on, number("gt", "1", None));
    off.style = Some(serde_json::from_value(json!({ "b": false })).unwrap());
    g.cond_formats = vec![
        rule("number", &on, number("gt", "1", None)),
        rule("own_row", &on, formula("=$A3>1")),
        rule("header", &on, formula("=A3>$C$1")),
        rule("column", &on, formula("=A3>SUM(A:A)")),
        rule("blank", &on, formula("=A3>$Z$1")),
        rule("ends", &on, ends),
        rule("fixed", &on, fixed),
        rule("other_sheet", &on, formula("=A3>Rates!A1")),
        off,
        rule("masked", &on, number("gt", "48151623", None)),
        rule("away", &[area(50, 0, 60, 0)], number("gt", "1", None)),
    ];
    let count = |s: &StyledSheet| {
        let (bytes, w) = write(s);
        let n = w
            .warnings
            .iter()
            .find(|w| w.code == ExportWarningCode::RulesNotExported);
        assert!(!sheet_xml(&bytes).contains("48151623"));
        (bytes, s.rules.len(), n.map_or(0, |w| w.count))
    };
    // The whole tab: only another sheet, "not bold" and the masked one.
    let (_, kept, left) = count(&styled_without(&g, None, 1_000, &["masked"]));
    assert_eq!((kept, left), (8, 3));
    // A4:B6: no header, no whole column, no ends of the whole range; `away` is not in it at all.
    let part = Some(area(3, 0, 5, 1));
    let (bytes, kept, left) = count(&styled_without(&g, part, 1_000, &["masked"]));
    assert_eq!((kept, left), (4, 6));
    let xml = sheet_xml(&bytes);
    assert!(xml.contains(r#"sqref="A4:B6""#), "{xml}");
    assert!(
        xml.contains("<formula>$A4&gt;1</formula>"),
        "for its new first cell: {xml}"
    );
    // The row cap cuts like a selection.
    let (_, kept, left) = count(&styled_without(&g, None, 5, &["masked"]));
    assert_eq!((kept, left), (5, 5), "`header` and `blank` are in the file");
}

fn band(range: CellRange, header: Option<&str>) -> Banding {
    let v = json!({ "id": "b", "range": range, "header": header, "first": "#aaaaaa",
                    "second": "#bbbbbb" });
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_cells_own_fill_beats_alternating_colours_in_the_file() {
    let mut g = values();
    let own = StyleAttrs {
        fill: Some("#112233".into()),
        b: true,
        ..StyleAttrs::default()
    };
    put(&mut g, 2, 0, "9", own.clone());
    put(&mut g, 3, 5, "", own);
    g.cells.get_mut(&(1, 0)).unwrap().style.b = true;
    g.banding = vec![band(area(0, 0, 11, 0), Some("#cccccc")), {
        let mut b = band(area(3, 4, 4, 5), None);
        b.id = "c".into();
        b
    }];
    // An import drops the look of blank cells past the last value.
    put(&mut g, 12, 5, "1", StyleAttrs::default());
    let back = import(&export(&g), Some(false));
    let fill = |r, c| back.cells.get(&(r, c)).and_then(|x| x.style.fill.clone());
    let column: Vec<_> = (0..13).map(|r| fill(r, 0).unwrap_or_default()).collect();
    let (h, a, b) = ("#cccccc", "#aaaaaa", "#bbbbbb");
    assert_eq!(
        column,
        [h, a, "#112233", a, b, a, b, a, b, a, b, a, ""],
        "also on blank cells"
    );
    assert!(back.cells[&(1, 0)].style.b, "the other formats stay");
    assert_eq!(back.cells[&(4, 0)].input, "4");
    assert_eq!(
        [fill(3, 4), fill(3, 5), fill(4, 4), fill(4, 5)].map(Option::unwrap_or_default),
        [a, "#112233", b, b]
    );
    assert!(back.banding.is_empty());

    // A part starts in the middle of the turn.
    let (bytes, _) = write(&styled(&g, Some(area(5, 0, 6, 0)), 100));
    assert_eq!(sheet_xml(&bytes).matches("<c ").count(), 2);
    let back = import(&bytes, Some(false));
    let fill = |r| back.cells.get(&(r, 0)).and_then(|x| x.style.fill.clone());
    assert_eq!(
        (fill(4), fill(5), fill(6)),
        (None, Some(a.into()), Some(b.into()))
    );
}

#[test]
fn alternating_colours_over_too_many_cells_are_left_out() {
    let mut g = values();
    let mut far = band(area(0, 10, 0, 10), None);
    far.id = "c".into();
    g.banding = vec![band(area(0, 0, 99_999, 2), None), far];
    put(&mut g, 0, 10, "1", StyleAttrs::default());
    let s = styled(&g, None, 1_000_000);
    assert_eq!((s.rules_left_out, s.rows), (1, 9));
    let back = import(&write(&s).0, Some(false));
    assert!(back.cells[&(0, 0)].style.fill.is_none());
    assert!(back.cells[&(0, 10)].style.fill.is_some());
    // The row cap makes it small enough.
    let s = styled(&g, None, 5);
    assert_eq!((s.rules_left_out, s.rows, s.truncated), (0, 5, true));
}
