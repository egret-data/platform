//! G5: `home`, the way back of a chart on a sheet of its own, follows the rows and columns of the
//! sheet it names as a floating chart's corner does, and undo gives back the exact old place (plan
//! 2026-12-25-r5-sheets-g5-floating-charts-plan.md). Pure: no database.

mod g5_common;

use egret_sheets::sheet::ops::OpFailure;
use egret_sheets::sheet::pivot_ops::Pivots;
use g5_common::*;
use serde_json::{json, Value};

fn lines(op: &str, at: u32, count: u32) -> Value {
    json!({ "op": op, "at": at, "count": count })
}

/// `c` alone on `s2`, with its home at `at` on `s1`.
fn away(at: (u32, u32)) -> World {
    let mut c = own("c");
    c["home"]["anchor"] = json!({ "r": at.0, "c": at.1 });
    World::with(&[], &[c])
}

fn home(w: &World) -> (u64, u64) {
    let at = &w.object("c")["home"]["anchor"];
    (at["r"].as_u64().unwrap(), at["c"].as_u64().unwrap())
}

/// Each op alone with the home at F6, with undo and redo; then where the home is.
#[track_caller]
fn each(cases: Vec<(Value, (u64, u64))>) {
    for (op, want) in cases {
        let mut w = away((5, 5));
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(home(&w), want, "{op}");
    }
}

#[test]
fn lines_inserted_before_the_home_move_it() {
    each(vec![
        (lines("insert_rows", 0, 2), (7, 5)),
        (lines("insert_rows", 5, 3), (8, 5)),
        (lines("insert_cols", 0, 1), (5, 6)),
        (lines("insert_cols", 5, 2), (5, 7)),
    ]);
}

#[test]
fn lines_inserted_or_deleted_after_the_home_leave_it() {
    each(vec![
        (lines("insert_rows", 6, 2), (5, 5)),
        (lines("insert_cols", 6, 2), (5, 5)),
        (lines("delete_rows", 6, 2), (5, 5)),
        (lines("delete_cols", 6, 2), (5, 5)),
    ]);
}

#[test]
fn lines_deleted_before_the_home_move_it_back() {
    each(vec![
        (lines("delete_rows", 0, 2), (3, 5)),
        (lines("delete_cols", 4, 1), (5, 4)),
    ]);
}

#[test]
fn a_home_whose_line_is_deleted_takes_the_next_line() {
    each(vec![
        (lines("delete_rows", 5, 1), (5, 5)),
        (lines("delete_rows", 3, 4), (3, 5)),
        (lines("delete_cols", 5, 3), (5, 5)),
        (lines("delete_cols", 0, 9), (5, 0)),
    ]);
}

#[test]
fn a_home_at_the_edge_stays_on_the_sheet_and_comes_back() {
    for op in [lines("insert_rows", 0, 3), lines("insert_rows", 99_998, 1)] {
        let mut w = away((99_998, 701));
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(home(&w), (99_999, 701), "{op}");
    }
    let mut w = away((99_999, 701));
    let ops = json!([lines("insert_cols", 3, 5), lines("delete_rows", 99_990, 10)]);
    w.there_and_back(ops, Pivots::none());
    assert_eq!(home(&w), (99_990, 701));
}

/// The answer names the sheet the chart is on: a client that draws from it sees the new home.
#[test]
fn the_charts_own_sheet_counts_as_changed() {
    let mut w = away((5, 5));
    let done = w.run(json!([lines("insert_rows", 0, 1)]));
    assert_eq!(done.object_tabs.iter().collect::<Vec<_>>(), ["s2"]);
    assert_eq!(done.objects_changed, 1);
    let done = w.run(json!([lines("insert_rows", 90, 1)]));
    assert!(done.object_tabs.is_empty());
    assert_eq!(done.objects_changed, 0);
}

/// Lines of any other sheet leave it, also when its own sheet is gone.
#[test]
fn lines_of_another_sheet_leave_the_home() {
    let mut c = own("c");
    c["home"] = json!({ "tab": "gone", "anchor": { "r": 5, "c": 5 } });
    let mut w = World::with(&[], &[c]);
    let ops = json!([
        lines("insert_rows", 0, 1),
        lines("delete_cols", 0, 9),
        lines("delete_rows", 3, 4)
    ]);
    let done = w.there_and_back(ops, Pivots::none());
    assert_eq!(home(&w), (5, 5));
    assert!(done.object_tabs.is_empty());
}

/// A request that is refused leaves the home where it was.
#[test]
fn a_refused_request_leaves_the_home() {
    let mut w = away((5, 5));
    w.g1.cells.insert((99_999, 0), Default::default());
    let e = w.try_run(json!([lines("insert_rows", 0, 1)]));
    assert!(matches!(e, Err(OpFailure::Invalid { .. })), "{e:?}");
}

#[test]
fn only_a_chart_with_a_sheet_of_its_own_takes_a_home() {
    let to = json!({ "tab": "s1", "anchor": { "r": 2, "c": 3 } });
    let op = |id: &str, home: &Value| {
        json!([{ "op": "object_move", "tab": if id == "c" { "s2" } else { "s1" }, "id": id,
                 "anchor": { "r": 1, "c": 1 }, "home": home }])
    };
    let mut w = World::with(&[chart("a"), table_at("t", (30, 1), (3, 2))], &[own("c")]);
    w.there_and_back(op("c", &to), Pivots::none());
    assert_eq!(home(&w), (2, 3));
    for id in ["a", "t"] {
        let e = w.try_run(op(id, &to));
        assert!(matches!(e, Err(OpFailure::Invalid { .. })), "{id}: {e:?}");
    }
    let mut w = away((5, 5));
    for bad in [
        json!({ "tab": "s1", "anchor": { "r": 100_000, "c": 0 } }),
        json!({ "tab": "s1", "anchor": { "r": 0, "c": 702 } }),
        json!({ "tab": "Not A Key", "anchor": { "r": 0, "c": 0 } }),
    ] {
        let e = w.try_run(op("c", &bad));
        assert!(matches!(e, Err(OpFailure::Invalid { .. })), "{bad}: {e:?}");
    }
}

#[test]
fn random_line_edits_are_undone_and_done_again() {
    let mut seed: u64 = 0x5eed_2027;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % u64::from(n)) as u32
    };
    for round in 0..600 {
        let at = match next(4) {
            0 => (99_990 + next(10), 692 + next(10)),
            _ => (next(12), next(12)),
        };
        let mut w = away(at);
        w.objects
            .get_mut("s1")
            .unwrap()
            .push(serde_json::from_value(chart_at("a", (next(12), next(12)), (480, 300))).unwrap());
        let ops: Vec<Value> = (0..1 + next(5))
            .map(|_| {
                let op = ["insert_rows", "insert_cols", "delete_rows", "delete_cols"];
                let far = if next(5) == 0 { 685 } else { 0 };
                lines(op[next(4) as usize], far + next(12), 1 + next(4))
            })
            .collect();
        let what = format!("round {round}, home {at:?}: {}", json!(ops));
        let there = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.there_and_back(json!(ops), Pivots::none());
        }));
        assert!(there.is_ok(), "{what}");
    }
}
