//! G7a T6 — clear formatting resets the new styles; custom number format guard (plan
//! 2026-12-24-r5-sheets-g7a-format-plan.md §T6).

mod g7a_common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use egret_sheets::sheet::content::{hash, Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::ops::{apply, validate_patch, Applied, OpFailure};
use egret_sheets::{
    BorderPreset, BorderSide, BorderStyle, CellOp, CellRange, ClearWhat, MergeMode, StylePatch,
};
use serde_json::{json, Value};

use g7a_common::{fixture, get, one_sheet_workbook, open, ops};

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn b2d4() -> CellRange {
    range(1, 1, 3, 3)
}

fn run(grid: &mut Grid, ops: &[CellOp]) -> Result<Applied, OpFailure> {
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), grid)]);
    apply(&mut grids, &BTreeSet::new(), "t1", ops)
}

fn clear(r: CellRange, what: ClearWhat) -> CellOp {
    CellOp::Clear {
        tab: None,
        range: r,
        what,
    }
}

/// B2:D4 merged with "v" in B2, an outer box, bold, red text, yellow fill, wrap and Georgia 14.
fn styled_merge() -> Grid {
    let mut g = Grid::default();
    g.cells.insert(
        (1, 1),
        GridCell {
            input: "v".into(),
            ..GridCell::default()
        },
    );
    let style: StylePatch = serde_json::from_value(json!({
        "b": true, "color": "#ff0000", "fill": "#fde68a", "wrap": "wrap",
        "font": "Georgia", "size": 14, "strike": true, "v": "middle", "h": "center",
        "num_fmt": "0.00"
    }))
    .unwrap();
    run(
        &mut g,
        &[
            CellOp::Merge {
                tab: None,
                range: b2d4(),
                mode: MergeMode::All,
            },
            CellOp::Format {
                tab: None,
                range: b2d4(),
                style,
            },
            CellOp::Borders {
                tab: None,
                range: b2d4(),
                preset: BorderPreset::Outer,
                side: Some(BorderSide {
                    style: BorderStyle::Thin,
                    color: "#000000".into(),
                }),
            },
        ],
    )
    .unwrap();
    g
}

fn styles_in(g: &Grid, r: &CellRange) -> Vec<StyleAttrs> {
    g.cells
        .iter()
        .filter(|((rr, cc), _)| *rr >= r.r0 && *rr <= r.r1 && *cc >= r.c0 && *cc <= r.c1)
        .map(|(_, x)| x.style.clone())
        .collect()
}

#[test]
fn clear_formats_on_a_bordered_merged_area_drops_every_style_and_keeps_the_merge() {
    let mut g = styled_merge();
    assert!(styles_in(&g, &b2d4())
        .iter()
        .any(|s| s.borders.top.is_some()));
    let start = hash(&g.to_content());
    let a = run(&mut g, &[clear(b2d4(), ClearWhat::Formats)]).unwrap();
    assert!(
        styles_in(&g, &b2d4()).iter().all(StyleAttrs::is_default),
        "every style field, borders included, is reset"
    );
    assert_eq!(g.merges, vec![b2d4()], "clear does not unmerge");
    assert_eq!(g.cells[&(1, 1)].input, "v", "formats only");
    assert!(!a.merges.contains("t1"));
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(hash(&g.to_content()), start, "undo restores every style");
}

#[test]
fn clear_all_on_a_merged_area_keeps_the_merge() {
    let mut g = styled_merge();
    run(&mut g, &[clear(b2d4(), ClearWhat::All)]).unwrap();
    assert!(g.cells.is_empty(), "{:?}", g.cells);
    assert_eq!(g.merges, vec![b2d4()]);
}

fn num_fmt(v: &str) -> StylePatch {
    serde_json::from_value(json!({ "num_fmt": v })).unwrap()
}

const NUM_FMT_REASON: &str =
    "Number format must be at most 100 characters, with no control characters.";

#[test]
fn num_fmt_guard_length_and_control_characters() {
    let ok = "0".repeat(100);
    assert!(validate_patch(0, &num_fmt(&ok)).is_ok());
    assert!(validate_patch(0, &num_fmt("#,##0.0,,\"M\"")).is_ok());
    assert!(validate_patch(0, &num_fmt("")).is_ok(), "empty is General");
    for bad in [
        "0".repeat(101),
        "0.00\u{7}".into(),
        "0\n0".into(),
        "0\u{7f}".into(),
    ] {
        match validate_patch(3, &num_fmt(&bad)) {
            Err(OpFailure::Field {
                index,
                field,
                reason,
            }) => {
                assert_eq!(index, 3);
                assert_eq!(field, "ops[3].style.num_fmt");
                assert_eq!(reason, NUM_FMT_REASON);
            }
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    // 100 characters, not bytes: 100 × "é" is 200 bytes and fine.
    assert!(validate_patch(0, &num_fmt(&"é".repeat(100))).is_ok());
}

fn cell(changed: &Value, r: u64, c: u64) -> Option<&Value> {
    changed
        .as_array()?
        .iter()
        .find(|x| x["r"] == r && x["c"] == c)
}

#[tokio::test]
async fn bad_num_fmt_is_400_with_the_field_and_nothing_is_written() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    for v in ["0".repeat(101), "0.00\u{7}".to_string()] {
        let (s, _, b) = ops(
            &f,
            id,
            "s1",
            &etag,
            json!([
                { "op": "set", "r": 0, "c": 0, "input": "1" },
                { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": { "num_fmt": v } }
            ]),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["code"], "invalid_op", "{b}");
        assert_eq!(b["details"]["index"], 1, "{b}");
        assert_eq!(b["details"]["field"], "ops[1].style.num_fmt", "{b}");
        assert_eq!(b["details"]["reason"], NUM_FMT_REASON, "{b}");
    }
    let (_, etag_after) = get(&f, id).await;
    assert_eq!(etag_after, etag, "nothing was written");
}

#[tokio::test]
async fn millions_format_is_stored_and_formatted_by_ironcalc() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let fmt = "#,##0.0,,\"M\"";
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([
            { "op": "set", "r": 0, "c": 0, "input": "12345678" },
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": { "num_fmt": fmt } }
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let a1 = cell(&b["changed"], 0, 0).expect("A1");
    assert_eq!(a1["f"], "12.3M", "{b}");
    let style = b["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == a1["s"])
        .expect("A1's style");
    assert_eq!(style["num_fmt"], fmt, "{b}");
    let (s, snap) = open(&f, &f.owner_tok, id, "s1").await;
    assert_eq!(s, StatusCode::OK, "{snap}");
    assert!(
        snap["sheet"]["styles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["num_fmt"] == fmt),
        "stored: {snap}"
    );
}

#[tokio::test]
async fn a_format_ironcalc_cannot_read_still_shows_the_value() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([
            { "op": "set", "r": 0, "c": 0, "input": "42" },
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": { "num_fmt": "[[[" } }
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let a1 = cell(&b["changed"], 0, 0).expect("A1");
    assert_eq!(a1["v"], json!({ "t": "n", "v": "42" }), "{b}");
    assert!(a1["f"].is_null(), "the plain value shows, not #VALUE!: {b}");
}
