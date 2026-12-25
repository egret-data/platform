//! G3 B4 — `check_bounds`: one footprint rule for every object op (C7). Pure, no database.

use egret_sheets::dto::SheetObject;
use egret_sheets::sheet::ops::{check_bounds, OpFailure};
use serde_json::{json, Value};

fn table(r: u32, c: u32, rows: u32, cols: u32, fill: bool) -> SheetObject {
    serde_json::from_value(json!({
        "type": "table", "id": "t1", "name": "Orders", "anchor": { "r": r, "c": c },
        "size": { "rows": rows, "cols": cols }, "fill_sheet": fill,
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                    "sql": "SELECT 1" } }))
    .unwrap()
}

fn reason(r: Result<(), OpFailure>) -> Option<String> {
    match r {
        Ok(()) => None,
        Err(OpFailure::Invalid { reason, .. }) => Some(reason),
        Err(other) => panic!("not an invalid_op: {other:?}"),
    }
}

#[test]
fn the_last_row_is_the_limit_and_the_next_is_refused() {
    // A table's footprint ends `rows + 1` below its anchor (caption and header lines).
    assert_eq!(
        reason(check_bounds(0, &table(83, 0, 15, 6, false), 100)),
        None
    );
    let r = reason(check_bounds(0, &table(84, 0, 15, 6, false), 100)).expect("refused");
    assert!(r.contains("100 rows"), "{r}");
}

#[test]
fn the_last_column_is_702_and_the_next_is_refused() {
    assert_eq!(
        reason(check_bounds(0, &table(0, 697, 5, 5, false), 100_000)),
        None
    );
    let r = reason(check_bounds(0, &table(0, 698, 5, 5, false), 100_000)).expect("refused");
    assert!(r.contains("outside the sheet"), "{r}");
}

#[test]
fn a_fill_sheet_table_covers_the_sheet_and_is_never_out_of_bounds() {
    assert_eq!(
        reason(check_bounds(0, &table(0, 0, 15, 6, true), 100)),
        None
    );
    // Turning `fill_sheet` off at an anchor that no longer fits is refused.
    assert!(reason(check_bounds(0, &table(99_995, 0, 15, 6, false), 100_000)).is_some());
}

#[test]
fn an_anchor_near_u32_max_is_refused_without_overflow() {
    for (r, c) in [(u32::MAX, 0), (0, u32::MAX), (u32::MAX - 1, u32::MAX - 1)] {
        assert!(
            reason(check_bounds(
                2,
                &table(r, c, u32::MAX, u32::MAX, false),
                u32::MAX
            ))
            .is_some(),
            "{r},{c}"
        );
    }
}

#[test]
fn the_index_of_the_failing_op_is_reported() {
    let Err(OpFailure::Invalid { index, .. }) = check_bounds(7, &table(0, 800, 5, 5, false), 100)
    else {
        panic!("expected a refusal")
    };
    assert_eq!(index, 7);
    let _: Value = json!(null);
}
