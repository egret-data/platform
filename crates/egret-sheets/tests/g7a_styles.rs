//! G7a T2 — style patch validation, border presets, rendering-neutral storage (plan
//! 2026-12-24-r5-sheets-g7a-format-plan.md §T2, Review Focus 5).

mod g7a_common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use egret_sheets::sheet::borders::expand_borders;
use egret_sheets::sheet::content::{hash, Grid, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::ops::{
    apply, cells_covered, cells_touched, validate_patch, Applied, OpFailure,
};
use egret_sheets::{
    BorderPreset, BorderSide, BorderStyle, BordersPatch, CellOp, CellRange, StylePatch,
};
use serde_json::{json, Value};

use g7a_common::{etag_of, fixture, get, one_sheet_workbook, ops};

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn thin() -> BorderSide {
    BorderSide {
        style: BorderStyle::Thin,
        color: "#000000".into(),
    }
}

fn run(grid: &mut Grid, ops: &[CellOp]) -> Result<Applied, OpFailure> {
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), grid)]);
    apply(&mut grids, &BTreeSet::new(), "t1", ops)
}

fn borders(r: CellRange, preset: BorderPreset) -> CellOp {
    CellOp::Borders {
        tab: None,
        range: r,
        preset,
        side: (preset != BorderPreset::None).then(thin),
    }
}

fn format(r: CellRange, style: StylePatch) -> CellOp {
    CellOp::Format {
        tab: None,
        range: r,
        style,
    }
}

/// Stored border sides of (r, c) as `[top, right, bottom, left]` presence.
fn sides(g: &Grid, r: u32, c: u32) -> [bool; 4] {
    match g.cells.get(&(r, c)) {
        None => [false; 4],
        Some(cell) => {
            let b = &cell.style.borders;
            [
                b.top.is_some(),
                b.right.is_some(),
                b.bottom.is_some(),
                b.left.is_some(),
            ]
        }
    }
}

// ── validate_patch: every invalid value names its field with a plain sentence ──

fn field_err(p: StylePatch) -> (String, String) {
    match validate_patch(3, &p) {
        Err(OpFailure::Field {
            index,
            field,
            reason,
        }) => {
            assert_eq!(index, 3);
            (field, reason)
        }
        other => panic!("expected a field error for {p:?}, got {other:?}"),
    }
}

#[test]
fn each_invalid_style_value_names_its_field_and_says_why() {
    let cases: Vec<(StylePatch, &str, &str)> = vec![
        (
            StylePatch {
                size: Some(Some(json!(0))),
                ..Default::default()
            },
            "ops[3].style.size",
            "Font size must be a whole number from 6 to 72.",
        ),
        (
            StylePatch {
                size: Some(Some(json!(73))),
                ..Default::default()
            },
            "ops[3].style.size",
            "Font size must be a whole number from 6 to 72.",
        ),
        (
            StylePatch {
                size: Some(Some(json!(5))),
                ..Default::default()
            },
            "ops[3].style.size",
            "Font size must be a whole number from 6 to 72.",
        ),
        (
            StylePatch {
                font: Some(Some("Comic Sans MS".into())),
                ..Default::default()
            },
            "ops[3].style.font",
            "Pick a font from the list: Inter, Arial, Calibri, Courier New, Georgia, Roboto Mono, Times New Roman or Verdana.",
        ),
        (
            StylePatch {
                color: Some(Some("red".into())),
                ..Default::default()
            },
            "ops[3].style.color",
            "Text colour must be a hex colour such as #1f2937.",
        ),
        (
            StylePatch {
                color: Some(Some("#12345".into())),
                ..Default::default()
            },
            "ops[3].style.color",
            "Text colour must be a hex colour such as #1f2937.",
        ),
        (
            StylePatch {
                fill: Some(Some("#12345g".into())),
                ..Default::default()
            },
            "ops[3].style.fill",
            "Fill colour must be a hex colour such as #fde68a.",
        ),
        (
            StylePatch {
                borders: Some(Some(BordersPatch {
                    left: Some(Some(BorderSide {
                        style: BorderStyle::Dashed,
                        color: "blue".into(),
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            },
            "ops[3].style.borders.left.color",
            "Border colour must be a hex colour such as #000000.",
        ),
    ];
    for (p, field, reason) in cases {
        assert_eq!(field_err(p), (field.to_string(), reason.to_string()));
    }
}

#[test]
fn valid_values_and_resets_pass_validation() {
    let ok = StylePatch {
        font: Some(Some("Times New Roman".into())),
        size: Some(Some(json!(6))),
        color: Some(Some("#ABCDEF".into())),
        fill: Some(None),
        strike: Some(Some(true)),
        borders: Some(Some(BordersPatch {
            top: Some(None),
            ..Default::default()
        })),
        ..Default::default()
    };
    assert_eq!(validate_patch(0, &ok), Ok(()));
    let ok72 = StylePatch {
        size: Some(Some(json!(72))),
        font: Some(None),
        ..Default::default()
    };
    assert_eq!(validate_patch(0, &ok72), Ok(()));
}

#[test]
fn a_bad_border_side_colour_on_the_borders_op_names_ops_i_side_color() {
    let mut g = Grid::default();
    let op = CellOp::Borders {
        tab: None,
        range: range(0, 0, 1, 1),
        preset: BorderPreset::All,
        side: Some(BorderSide {
            style: BorderStyle::Thick,
            color: "#zzzzzz".into(),
        }),
    };
    let err = run(
        &mut g,
        &[format(range(5, 5, 5, 5), StylePatch::default()), op],
    )
    .unwrap_err();
    assert_eq!(
        err,
        OpFailure::Field {
            index: 1,
            field: "ops[1].side.color".into(),
            reason: "Border colour must be a hex colour such as #000000.".into(),
        }
    );
}

// ── storage: lower-case colours, patch keeps other fields, undo restores the hash ──

#[test]
fn upper_and_lower_case_hex_give_one_style_id_stored_lower_case() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[
            format(
                range(0, 0, 0, 0),
                StylePatch {
                    fill: Some(Some("#ABCDEF".into())),
                    ..Default::default()
                },
            ),
            format(
                range(1, 0, 1, 0),
                StylePatch {
                    fill: Some(Some("#abcdef".into())),
                    ..Default::default()
                },
            ),
            CellOp::Borders {
                tab: None,
                range: range(2, 0, 2, 0),
                preset: BorderPreset::Top,
                side: Some(BorderSide {
                    style: BorderStyle::Thin,
                    color: "#00FF00".into(),
                }),
            },
        ],
    )
    .unwrap();
    let c = g.to_content();
    assert_eq!(c.cells[0].3, c.cells[1].3, "one style id: {:?}", c.styles);
    let s = c.styles.iter().find(|s| s.id == c.cells[0].3).unwrap();
    assert_eq!(s.fill.as_deref(), Some("#abcdef"));
    assert_eq!(
        g.cells[&(2, 0)].style.borders.top.as_ref().unwrap().color,
        "#00ff00"
    );
}

#[test]
fn format_with_only_strike_keeps_an_existing_fill_and_font() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[
            format(
                range(0, 0, 0, 0),
                StylePatch {
                    fill: Some(Some("#fde68a".into())),
                    font: Some(Some("Georgia".into())),
                    size: Some(Some(json!(14))),
                    ..Default::default()
                },
            ),
            format(
                range(0, 0, 0, 0),
                StylePatch {
                    strike: Some(Some(true)),
                    ..Default::default()
                },
            ),
        ],
    )
    .unwrap();
    let s = &g.cells[&(0, 0)].style;
    assert!(s.strike);
    assert_eq!(s.fill.as_deref(), Some("#fde68a"));
    assert_eq!(s.font.as_deref(), Some("Georgia"));
    assert_eq!(s.size, Some(14));
}

#[test]
fn every_new_field_then_undo_restores_the_hash() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[
            CellOp::Set {
                tab: None,
                r: 1,
                c: 1,
                input: "42".into(),
            },
            format(
                range(1, 1, 1, 1),
                StylePatch {
                    b: Some(Some(true)),
                    color: Some(Some("#111111".into())),
                    ..Default::default()
                },
            ),
        ],
    )
    .unwrap();
    let before = hash(&g.to_content());
    let patch = StylePatch {
        font: Some(Some("Arial".into())),
        size: Some(Some(json!(18))),
        color: Some(Some("#FF0000".into())),
        fill: Some(Some("#fde68a".into())),
        strike: Some(Some(true)),
        v: Some(Some(egret_sheets::VAlign::Middle)),
        wrap: Some(Some(egret_sheets::Wrap::Clip)),
        borders: Some(Some(BordersPatch {
            top: Some(Some(thin())),
            ..Default::default()
        })),
        ..Default::default()
    };
    let applied = run(&mut g, &[format(range(1, 1, 2, 2), patch)]).unwrap();
    assert_ne!(hash(&g.to_content()), before);
    run(&mut g, &applied.inverse).unwrap();
    assert_eq!(hash(&g.to_content()), before);
}

#[test]
fn borders_none_then_undo_restores_the_cells_just_outside_too() {
    let mut g = Grid::default();
    run(&mut g, &[borders(range(1, 1, 3, 3), BorderPreset::All)]).unwrap();
    let before = hash(&g.to_content());
    let applied = run(&mut g, &[borders(range(2, 2, 2, 2), BorderPreset::None)]).unwrap();
    assert_ne!(hash(&g.to_content()), before);
    run(&mut g, &applied.inverse).unwrap();
    assert_eq!(hash(&g.to_content()), before);
}

// ── Review Focus 5 ───────────────────────────────────────────────────────────

#[test]
fn review_focus_5_none_on_c3_inside_an_outer_box_keeps_the_box() {
    let mut g = Grid::default();
    // B2:D4 = rows 1..3, cols 1..3.
    run(
        &mut g,
        &[
            borders(range(1, 1, 3, 3), BorderPreset::Outer),
            borders(range(2, 2, 2, 2), BorderPreset::None),
        ],
    )
    .unwrap();
    // C3 never had sides; the outer box is untouched.
    assert_eq!(sides(&g, 2, 2), [false; 4]);
    assert_eq!(sides(&g, 1, 2), [true, false, false, false], "C2 top");
    assert_eq!(sides(&g, 3, 2), [false, false, true, false], "C4 bottom");
    assert_eq!(sides(&g, 2, 1), [false, false, false, true], "B3 left");
    assert_eq!(sides(&g, 2, 3), [false, true, false, false], "D3 right");
    assert_eq!(sides(&g, 1, 1), [true, false, false, true], "B2 corner");
    assert_eq!(sides(&g, 3, 3), [false, true, true, false], "D4 corner");
}

#[test]
fn review_focus_5_none_on_c3_inside_all_borders_clears_the_facing_sides() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[
            borders(range(1, 1, 3, 3), BorderPreset::All),
            borders(range(2, 2, 2, 2), BorderPreset::None),
        ],
    )
    .unwrap();
    assert_eq!(sides(&g, 2, 2), [false; 4], "C3 loses every side");
    assert_eq!(
        sides(&g, 1, 2),
        [true, true, false, true],
        "C2 loses bottom"
    );
    assert_eq!(sides(&g, 3, 2), [false, true, true, true], "C4 loses top");
    assert_eq!(sides(&g, 2, 1), [true, false, true, true], "B3 loses right");
    assert_eq!(sides(&g, 2, 3), [true, true, true, false], "D3 loses left");
    // Elsewhere the box is unchanged.
    assert_eq!(sides(&g, 1, 1), [true; 4]);
    assert_eq!(sides(&g, 3, 3), [true; 4]);
}

#[test]
fn none_on_a1_has_no_outside_neighbours_above_or_left_and_does_not_panic() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[
            borders(range(0, 0, 1, 1), BorderPreset::All),
            borders(range(0, 0, 0, 0), BorderPreset::None),
        ],
    )
    .unwrap();
    assert_eq!(sides(&g, 0, 0), [false; 4]);
    assert_eq!(sides(&g, 0, 1), [true, true, true, false]);
    assert_eq!(sides(&g, 1, 0), [false, true, true, true]);
    let last = range(MAX_ROWS - 1, MAX_COLS - 1, MAX_ROWS - 1, MAX_COLS - 1);
    run(&mut g, &[borders(last, BorderPreset::None)]).unwrap();
}

#[test]
fn outer_on_one_cell_sets_its_four_sides() {
    let mut g = Grid::default();
    run(&mut g, &[borders(range(4, 4, 4, 4), BorderPreset::Outer)]).unwrap();
    assert_eq!(sides(&g, 4, 4), [true; 4]);
}

// ── expand_borders, one preset at a time on C3:E5 (rows 2..4, cols 2..4) ──────

fn bp(
    top: Option<bool>,
    right: Option<bool>,
    bottom: Option<bool>,
    left: Option<bool>,
) -> BordersPatch {
    let v = |x: Option<bool>| x.map(|set| set.then(thin));
    BordersPatch {
        top: v(top),
        right: v(right),
        bottom: v(bottom),
        left: v(left),
    }
}

const R: CellRange = CellRange {
    r0: 2,
    c0: 2,
    r1: 4,
    c1: 4,
};

#[test]
fn expand_all_and_outer() {
    let t = Some(true);
    assert_eq!(
        expand_borders(&R, BorderPreset::All, Some(&thin())),
        vec![(R, bp(t, t, t, t))]
    );
    assert_eq!(
        expand_borders(&R, BorderPreset::Outer, Some(&thin())),
        vec![
            (range(2, 2, 2, 4), bp(t, None, None, None)),
            (range(2, 4, 4, 4), bp(None, t, None, None)),
            (range(4, 2, 4, 4), bp(None, None, t, None)),
            (range(2, 2, 4, 2), bp(None, None, None, t)),
        ]
    );
}

#[test]
fn expand_inner_horizontal_vertical_use_one_side_per_edge() {
    let t = Some(true);
    let h = vec![(range(2, 2, 3, 4), bp(None, None, t, None))];
    let v = vec![(range(2, 2, 4, 3), bp(None, t, None, None))];
    assert_eq!(
        expand_borders(&R, BorderPreset::Horizontal, Some(&thin())),
        h
    );
    assert_eq!(expand_borders(&R, BorderPreset::Vertical, Some(&thin())), v);
    let mut inner = h.clone();
    inner.extend(v.clone());
    assert_eq!(
        expand_borders(&R, BorderPreset::Inner, Some(&thin())),
        inner
    );
    // A single row has no horizontal inner edge; a single column no vertical one.
    let row = range(2, 2, 2, 4);
    assert_eq!(
        expand_borders(&row, BorderPreset::Horizontal, Some(&thin())),
        vec![]
    );
    let col = range(2, 2, 4, 2);
    assert_eq!(
        expand_borders(&col, BorderPreset::Vertical, Some(&thin())),
        vec![]
    );
}

#[test]
fn expand_single_edges() {
    let t = Some(true);
    assert_eq!(
        expand_borders(&R, BorderPreset::Top, Some(&thin())),
        vec![(range(2, 2, 2, 4), bp(t, None, None, None))]
    );
    assert_eq!(
        expand_borders(&R, BorderPreset::Bottom, Some(&thin())),
        vec![(range(4, 2, 4, 4), bp(None, None, t, None))]
    );
    assert_eq!(
        expand_borders(&R, BorderPreset::Left, Some(&thin())),
        vec![(range(2, 2, 4, 2), bp(None, None, None, t))]
    );
    assert_eq!(
        expand_borders(&R, BorderPreset::Right, Some(&thin())),
        vec![(range(2, 4, 4, 4), bp(None, t, None, None))]
    );
}

#[test]
fn expand_none_clears_the_range_and_the_facing_sides_just_outside() {
    let f = Some(false);
    assert_eq!(
        expand_borders(&R, BorderPreset::None, None),
        vec![
            (R, bp(f, f, f, f)),
            (range(1, 2, 1, 4), bp(None, None, f, None)),
            (range(5, 2, 5, 4), bp(f, None, None, None)),
            (range(2, 1, 4, 1), bp(None, f, None, None)),
            (range(2, 5, 4, 5), bp(None, None, None, f)),
        ]
    );
    // At A1 there is no row above or column to the left.
    assert_eq!(
        expand_borders(&range(0, 0, 0, 0), BorderPreset::None, None),
        vec![
            (range(0, 0, 0, 0), bp(f, f, f, f)),
            (range(1, 0, 1, 0), bp(f, None, None, None)),
            (range(0, 1, 0, 1), bp(None, None, None, f)),
        ]
    );
}

#[test]
fn borders_count_their_range_area_toward_the_request_limit() {
    let op = borders(range(0, 0, 999, 99), BorderPreset::All);
    assert_eq!(cells_touched(&[op]), 100_000);
}

// ── `none` counts the neighbours it clears (QA probe: 100,000 selected, 132,000 touched) ──

#[test]
fn borders_none_counts_the_ring_just_outside_its_range() {
    // 998 × 98 selected; the ring around it makes 1,000 × 100.
    let op = borders(range(1, 1, 998, 98), BorderPreset::None);
    assert_eq!(cells_touched(&[op]), 100_000);
}

#[test]
fn borders_none_whose_ring_passes_the_limit_counts_past_it() {
    // 999 × 99 = 98,901 selected, but 1,001 × 101 cells are written.
    let op = borders(range(1, 1, 999, 99), BorderPreset::None);
    assert_eq!(cells_touched(&[op]), 1_001 * 101);
}

#[test]
fn borders_none_at_a1_is_clipped_above_and_left() {
    let op = borders(range(0, 0, 9, 9), BorderPreset::None);
    assert_eq!(cells_touched(&[op]), 11 * 11);
    let one = borders(range(0, 0, 0, 0), BorderPreset::None);
    assert_eq!(cells_touched(&[one]), 2 * 2);
}

#[test]
fn borders_none_at_the_last_row_and_column_is_clipped_below_and_right() {
    let r = range(MAX_ROWS - 10, MAX_COLS - 10, MAX_ROWS - 1, MAX_COLS - 1);
    assert_eq!(cells_touched(&[borders(r, BorderPreset::None)]), 11 * 11);
    let last = range(MAX_ROWS - 1, MAX_COLS - 1, MAX_ROWS - 1, MAX_COLS - 1);
    assert_eq!(cells_touched(&[borders(last, BorderPreset::None)]), 2 * 2);
}

#[test]
fn borders_none_over_the_whole_sheet_counts_the_sheet_once() {
    let r = range(0, 0, MAX_ROWS - 1, MAX_COLS - 1);
    assert_eq!(
        cells_touched(&[borders(r, BorderPreset::None)]),
        u64::from(MAX_ROWS) * u64::from(MAX_COLS)
    );
}

#[test]
fn borders_none_count_matches_the_range_its_inverse_restores() {
    let mut g = Grid::default();
    for r in [
        range(5, 5, 7, 9),
        range(0, 0, 3, 3),
        range(MAX_ROWS - 3, MAX_COLS - 2, MAX_ROWS - 1, MAX_COLS - 1),
    ] {
        let op = borders(r, BorderPreset::None);
        let applied = run(&mut g, std::slice::from_ref(&op)).unwrap();
        // The inverse's first op resets every cell the op may have written.
        let CellOp::Format { range: back, .. } = &applied.inverse[0] else {
            panic!(
                "inverse starts with a format reset: {:?}",
                applied.inverse[0]
            );
        };
        let area = u64::from(back.r1 - back.r0 + 1) * u64::from(back.c1 - back.c0 + 1);
        assert_eq!(cells_touched(&[op]), area, "{r:?}");
    }
}

#[test]
fn other_border_presets_write_inside_their_range_and_count_its_area() {
    let r = range(5, 5, 14, 14);
    for preset in [
        BorderPreset::All,
        BorderPreset::Outer,
        BorderPreset::Inner,
        BorderPreset::Horizontal,
        BorderPreset::Vertical,
        BorderPreset::Top,
        BorderPreset::Bottom,
        BorderPreset::Left,
        BorderPreset::Right,
    ] {
        let patches = expand_borders(&r, preset, Some(&thin()));
        for (p, _) in &patches {
            assert!(
                p.r0 >= r.r0 && p.c0 >= r.c0 && p.r1 <= r.r1 && p.c1 <= r.c1,
                "{preset:?} writes {p:?} outside {r:?}"
            );
        }
        assert_eq!(cells_touched(&[borders(r, preset)]), 100, "{preset:?}");
    }
}

#[test]
fn a_small_borders_none_and_its_undo_still_work() {
    let mut g = Grid::default();
    run(&mut g, &[borders(range(0, 0, 6, 6), BorderPreset::All)]).unwrap();
    let before = hash(&g.to_content());
    let op = borders(range(2, 2, 4, 4), BorderPreset::None);
    assert_eq!(cells_touched(std::slice::from_ref(&op)), 25);
    let applied = run(&mut g, &[op]).unwrap();
    assert_eq!(sides(&g, 3, 3), [false; 4]);
    assert_eq!(
        sides(&g, 1, 3),
        [true, true, false, true],
        "D2 loses bottom"
    );
    assert!(cells_touched(&applied.inverse) <= 25 + 49);
    run(&mut g, &applied.inverse).unwrap();
    assert_eq!(hash(&g.to_content()), before);
}

#[test]
fn a_100_000_cell_all_borders_applies() {
    let mut g = Grid::default();
    run(&mut g, &[borders(range(0, 0, 999, 99), BorderPreset::All)]).unwrap();
    assert_eq!(g.cells.len(), 100_000);
}

#[test]
fn patch_on_empty_cells_creates_styled_empties_only_when_not_default() {
    let mut g = Grid::default();
    run(
        &mut g,
        &[format(
            range(0, 0, 1, 1),
            StylePatch {
                fill: Some(None),
                strike: Some(Some(false)),
                ..Default::default()
            },
        )],
    )
    .unwrap();
    assert!(g.cells.is_empty(), "a reset on empty cells creates nothing");
    run(
        &mut g,
        &[format(
            range(0, 0, 1, 1),
            StylePatch {
                fill: Some(Some("#fde68a".into())),
                ..Default::default()
            },
        )],
    )
    .unwrap();
    assert_eq!(g.cells.len(), 4);
}

// ── route ────────────────────────────────────────────────────────────────────

fn content_of(doc: &Value) -> String {
    doc["doc"]["tabs"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn invalid_style_values_are_400_invalid_op_with_field_and_nothing_is_written() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let cases = [
        (json!({ "size": 0 }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "size": 73 }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "size": 300 }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "size": -1 }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "size": 6.5 }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "size": "12" }), "ops[0].style.size", "Font size must be a whole number from 6 to 72."),
        (json!({ "color": "red" }), "ops[0].style.color", "Text colour must be a hex colour such as #1f2937."),
        (json!({ "font": "Comic Sans MS" }), "ops[0].style.font",
         "Pick a font from the list: Inter, Arial, Calibri, Courier New, Georgia, Roboto Mono, Times New Roman or Verdana."),
        (json!({ "fill": "yellow" }), "ops[0].style.fill", "Fill colour must be a hex colour such as #fde68a."),
        (json!({ "borders": { "top": { "style": "thin", "color": "black" } } }),
         "ops[0].style.borders.top.color", "Border colour must be a hex colour such as #000000."),
    ];
    for (style, field, reason) in cases {
        let (s, _, b) = ops(
            &f,
            id,
            "s1",
            &etag,
            json!([{ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": style }]),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{style}: {b}");
        assert_eq!(b["code"], "invalid_op", "{b}");
        assert_eq!(b["details"]["index"], 0, "{b}");
        assert_eq!(b["details"]["field"], field, "{b}");
        assert_eq!(b["details"]["reason"], reason, "{b}");
    }
    let (_, etag_after) = get(&f, id).await;
    assert_eq!(etag_after, etag, "nothing was written");
}

#[tokio::test]
async fn fill_on_b2_c3_then_undo_restores_the_content_hash() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "set", "r": 1, "c": 1, "input": "7" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let start = content_of(&get(&f, id).await.0);
    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag_of(&h),
        json!([{ "op": "format", "range": { "r0": 1, "c0": 1, "r1": 2, "c1": 2 },
                 "style": { "fill": "#FDE68A" } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let fill = b["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|s| s["fill"].as_str())
        .expect("a style with fill");
    assert_eq!(fill, "#fde68a");
    assert_ne!(content_of(&get(&f, id).await.0), start);
    let (s, _, b) = ops(&f, id, "s1", &etag_of(&h), b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(content_of(&get(&f, id).await.0), start);
}

#[tokio::test]
async fn borders_over_the_request_limit_are_refused() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 1000, "c1": 99 },
                 "preset": "all", "side": { "style": "thin", "color": "#000000" } }]),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "sheet_too_large", "{b}");
    assert_eq!(b["details"]["kind"], "touched", "{b}");
}

fn none_op(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "op": "borders", "range": { "r0": r0, "c0": c0, "r1": r1, "c1": c1 }, "preset": "none" })
}

#[tokio::test]
async fn borders_none_whose_ring_is_exactly_the_limit_applies_at_the_route() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(&f, id, "s1", &etag, json!([none_op(1, 1, 998, 98)])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn borders_none_one_cell_past_the_limit_is_refused_at_the_route() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    // 100,000 for the ring plus one `set`.
    let body = json!([none_op(1, 1, 998, 98), { "op": "set", "r": 0, "c": 0, "input": "x" }]);
    let (s, _, b) = ops(&f, id, "s1", &etag, body).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "sheet_too_large", "{b}");
    assert_eq!(b["details"]["kind"], "touched", "{b}");
}

#[tokio::test]
async fn borders_none_selecting_under_the_limit_but_writing_over_it_is_refused() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    // 98,901 selected; 102,101 written with the ring (the QA probe's shape).
    let (s, _, b) = ops(&f, id, "s1", &etag, json!([none_op(1, 1, 999, 99)])).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["details"]["kind"], "touched", "{b}");
}

#[tokio::test]
async fn a_small_borders_none_and_its_undo_work_at_the_route() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let all = json!([{ "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 4, "c1": 4 },
                       "preset": "all", "side": { "style": "thin", "color": "#000000" } }]);
    let (s, h, b) = ops(&f, id, "s1", &etag, all).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let start = content_of(&get(&f, id).await.0);
    let (s, h, b) = ops(&f, id, "s1", &etag_of(&h), json!([none_op(1, 1, 3, 3)])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_ne!(content_of(&get(&f, id).await.0), start);
    let (s, _, b) = ops(&f, id, "s1", &etag_of(&h), b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(content_of(&get(&f, id).await.0), start);
}

#[tokio::test]
async fn borders_outer_applies_at_the_route_and_viewers_see_it() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "borders", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 },
                 "preset": "outer", "side": { "style": "double", "color": "#0000FF" } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, snap) = g7a_common::open(&f, &f.viewer_tok, id, "s1").await;
    assert_eq!(s, StatusCode::OK, "{snap}");
    let has = snap["sheet"]["styles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["borders"]["top"] == json!({ "style": "double", "color": "#0000ff" }));
    assert!(has, "{snap}");
}

// ── QA T1 review follow-ups ──────────────────────────────────────────────────

#[test]
fn a_null_border_side_resets_only_that_side_for_every_side() {
    for side in ["top", "right", "bottom", "left"] {
        let p: StylePatch = serde_json::from_value(json!({ "borders": { side: null } })).unwrap();
        let b = p
            .borders
            .clone()
            .expect("borders present")
            .expect("not null");
        let got = [&b.top, &b.right, &b.bottom, &b.left].map(|x| x.clone());
        for (name, v) in ["top", "right", "bottom", "left"].iter().zip(got) {
            if *name == side {
                assert_eq!(v, Some(None), "{side}: null resets");
            } else {
                assert_eq!(v, None, "{side}: {name} is kept");
            }
        }
    }
}

#[test]
fn size_accepts_any_json_value_so_validation_answers() {
    for v in [json!(300), json!(-1), json!(6.5), json!("12")] {
        let p: StylePatch = serde_json::from_value(json!({ "size": v })).unwrap();
        assert_eq!(field_err(p).0, "ops[3].style.size");
    }
}

#[test]
fn merge_and_unmerge_count_their_range_area_too() {
    let r = range(0, 0, 9, 9);
    let ops = [
        CellOp::Merge {
            tab: None,
            range: r,
            mode: egret_sheets::MergeMode::All,
        },
        CellOp::Unmerge {
            tab: None,
            range: r,
        },
    ];
    assert_eq!(cells_touched(&ops), 200);
}

#[tokio::test]
async fn viewers_cannot_borders_merge_or_unmerge() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let r = json!({ "r0": 0, "c0": 0, "r1": 1, "c1": 1 });
    for op in [
        json!({ "op": "borders", "range": r, "preset": "none" }),
        json!({ "op": "merge", "range": r, "mode": "all" }),
        json!({ "op": "unmerge", "range": r }),
    ] {
        let (s, _, b) = g7a_common::send(
            &f.app,
            "POST",
            &format!("/v1/ws/{}/sheets/{id}/tabs/s1/cells", f.slug),
            Some(&f.viewer_tok),
            &[("If-Match", etag.as_str())],
            Some(json!({ "ops": [op] })),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{op}: {b}");
    }
    let (_, etag_after) = get(&f, id).await;
    assert_eq!(etag_after, etag, "nothing was written");
}

#[test]
fn openapi_says_size_is_an_integer_from_6_to_72_on_patch_and_style() {
    let doc = serde_json::to_value(egret_sheets::openapi()).unwrap();
    for name in ["StylePatch", "CellStyle"] {
        let size = &doc["components"]["schemas"][name]["properties"]["size"];
        assert_eq!(size["minimum"], 6, "{name}: {size}");
        assert_eq!(size["maximum"], 72, "{name}: {size}");
        assert!(
            size["type"].to_string().contains("integer"),
            "{name}: {size}"
        );
    }
}

/// A clear, a reset, styles and values over one block count the block once; the same cells
/// written over and over count by the work.
#[test]
fn cells_several_ops_write_count_once_up_to_five_passes() {
    let clear = |r1: u32| {
        serde_json::from_value::<CellOp>(serde_json::json!({
            "op": "clear", "range": { "r0": 0, "c0": 0, "r1": r1, "c1": 9 }, "what": "all" }))
        .unwrap()
    };
    let inputs = vec![vec!["x"; 10]; 10];
    let set: CellOp = serde_json::from_value(
        serde_json::json!({ "op": "set_range", "r": 0, "c": 0, "inputs": inputs }),
    )
    .unwrap();
    assert_eq!(cells_covered(&[clear(9), set.clone()]), 100);
    assert_eq!(cells_covered(&[clear(9), set.clone(), clear(19)]), 200);
    let mut other = clear(9);
    if let CellOp::Clear { tab, .. } = &mut other {
        *tab = Some("s2".into());
    }
    assert_eq!(cells_covered(&[clear(9), other]), 200, "two sheets");
    assert_eq!(cells_covered(&vec![set.clone(); 5]), 100);
    assert_eq!(cells_covered(&vec![set; 500]), 10_000);
}
