//! The memory of a CSV file of a sheet with many connected tables: it goes with the cells the
//! tables have on the sheet, not with all the columns of their sources. Own test binary, as
//! `export_tables_memory.rs`: it swaps in a counting allocator. DB-gated; a fake streaming engine.
//! Run with `--no-capture` for the numbers.

mod export_common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use export_common::*;
use serde_json::{json, Value};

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
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        System.dealloc(p, l);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const ROWS: usize = 400;

/// Every table shows its first column of three; the third has 4 KiB per row, 1.6 MiB per table.
#[tokio::test]
async fn columns_that_are_not_on_the_sheet_are_not_kept() {
    let f = fixture().await;
    let long = "x".repeat(4096);
    let rows: Vec<Vec<Value>> = (1..=ROWS)
        .map(|i| vec![json!(i), json!("EU"), json!(long)])
        .collect();
    f.engine.set_rows_of("orders", None, rows);
    let mut peaks = Vec::new();
    for tables in [2u32, 40] {
        let objects = (0..tables)
            .map(|c| {
                let (id, name) = (format!("t{c}"), format!("Table {c}"));
                f.table_object(&id, &name, "orders", (0, c), (ROWS as u32, 1))
            })
            .collect();
        // Beside the last one, so that it too has one column.
        let wb = f.sheet_with(&[(3, tables, "beside")], objects).await;
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let (_, bytes) = f
            .exported(wb, &f.a_tok, json!({ "format": "csv", "scope": "tab" }))
            .await;
        let peak = PEAK.load(Ordering::Relaxed) - base;
        println!("{tables} tables: peak {} KiB", peak / 1024);
        peaks.push(peak);
        let lines = csv_lines(&bytes);
        assert_eq!(lines.len(), 1 + 2 + ROWS);
        assert!(lines[3].starts_with("1,1,"), "{}", lines[3]);
        assert!(!lines.iter().any(|l| l.contains("xxx")));
    }
    let more = peaks[1].saturating_sub(peaks[0]) / 1024 / 1024;
    assert!(more < 16, "38 more tables took {more} MiB more");
}
