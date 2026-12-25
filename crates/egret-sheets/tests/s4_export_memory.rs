//! S4 export of a sheet tab: memory follows the filled cells and the export limits, never the
//! size of the rectangle (security review E2). Own test binary: it swaps in a counting allocator
//! and reads the peak of live bytes, so it holds one test and nothing else runs beside it.
//! DB-gated on `egret_test`.

mod export_common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use export_common::*;
use serde_json::json;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l);
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = System.realloc(p, l, new);
        if !q.is_null() {
            if new >= l.size() {
                let now = LIVE.fetch_add(new - l.size(), Ordering::Relaxed) + new - l.size();
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(l.size() - new, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The most one export may hold on top of what the process already holds.
const BUDGET: usize = 64 * 1024 * 1024;

fn reset_peak() -> usize {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    base
}

#[tokio::test(flavor = "multi_thread")]
async fn a_huge_rectangle_costs_no_more_than_its_filled_cells_and_the_row_limit() {
    let f = fixture().await;
    f.set_export_max_rows(50).await;
    let wb = f
        .workbook(
            "Plan",
            vec![
                Fixture::sheet_tab("s1", "Empty"),
                Fixture::sheet_tab("s2", "Corner"),
            ],
        )
        .await;
    f.ops(
        wb,
        "s2",
        json!([{ "op": "set_range", "r": 99_999, "c": 701, "inputs": [["x"]] }]),
    )
    .await;

    // 1. The whole grid selected on an empty tab: 100,000 x 702 cells, none filled.
    let base = reset_peak();
    let id = f
        .start_ok(
            wb,
            "s1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection",
                    "selection": { "r0": 0, "c0": 0, "r1": 99_999, "c1": 701 } }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    let peak = PEAK.load(Ordering::Relaxed) - base;
    assert!(peak < BUDGET, "whole-grid selection peaked at {peak} bytes");
    assert_eq!(done["rows_written"], 50);
    assert_eq!(done["truncated"], true);
    f.cancel(wb, id, &f.a_tok).await;

    // 2. One value in the far corner, no selection: the used range is the whole grid.
    let base = reset_peak();
    let id = f
        .start_ok(
            wb,
            "s2",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    let peak = PEAK.load(Ordering::Relaxed) - base;
    assert!(peak < BUDGET, "far-corner export peaked at {peak} bytes");
    assert_eq!(done["rows_written"], 50);
    assert_eq!(done["truncated"], true);
}
