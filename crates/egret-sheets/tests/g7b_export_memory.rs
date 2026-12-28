//! G7b B7 step 4: the time and memory of a full-size styled export and of its import back:
//! 200,000 styled cells with 10,000 merges. Own test binary, as `s4_export_memory.rs`: it swaps in
//! a counting allocator and reads the peak of live bytes. Run with `--no-capture` for the numbers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use egret_sheets::export::styled::{write_styled_sheet, StyledSheet};
use egret_sheets::import::{
    convert_with_formats, detect, read_xlsx_with_formats, ImportCommit, ImportCommitColumn, Limits,
};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::{Cell, CellRange};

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
}

#[global_allocator]
static A: Counting = Counting;

const MIB: usize = 1024 * 1024;

fn measured<T>(what: &str, f: impl FnOnce() -> T) -> (T, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t = Instant::now();
    let out = f();
    let peak = PEAK.load(Ordering::Relaxed) - base;
    println!("{what}: {:?}, peak {} MiB", t.elapsed(), peak / MIB);
    (out, peak)
}

#[test]
fn two_hundred_thousand_styled_cells_and_ten_thousand_merges() {
    let mut g = Grid::default();
    let mut values = HashMap::new();
    // 20,000 rows of 10 columns, 1,000 distinct styles.
    for r in 0..20_000u32 {
        for c in 0..10u32 {
            let k = r * 10 + c;
            let style = StyleAttrs {
                b: k % 2 == 0,
                size: Some(11 + (k % 5) as u8),
                fill: Some(format!("#{:06x}", (k % 100) * 0x01_0305)),
                num_fmt: Some("#,##0.00".into()),
                ..StyleAttrs::default()
            };
            // Every second row starts with a merge of two cells.
            let hidden = r % 2 == 0 && c == 1;
            let input = if hidden { String::new() } else { k.to_string() };
            if !hidden {
                values.insert((r, c), Cell::N { v: input.clone() });
            }
            g.cells.insert((r, c), GridCell { input, style });
        }
        if r % 2 == 0 {
            g.merges.push(CellRange {
                r0: r,
                c0: 0,
                r1: r,
                c1: 1,
            });
        }
    }
    let dir = std::env::temp_dir().join(format!("egret-g7b7-mem-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("o.xlsx");
    let (written, peak) = measured("export", || {
        let s = StyledSheet::new(
            &g,
            |r, c| values.get(&(r, c)),
            None,
            1_000_000,
            "S",
            &Default::default(),
            &[],
        );
        assert_eq!((s.cells.len(), s.merges.len()), (200_000, 10_000));
        write_styled_sheet(&path, "Big", &s, &AtomicBool::new(false))
            .unwrap()
            .unwrap()
    });
    assert_eq!(written.rows, 20_000);
    assert!(peak < 500 * MIB, "export peaked at {} MiB", peak / MIB);

    let lim = Limits::new(100, 200_000);
    let (back, peak) = measured("import", || {
        let (_, s, f) = read_xlsx_with_formats(&path, None, &lim).unwrap();
        let det = detect(&s);
        let commit = ImportCommit {
            sheet: None,
            header: det.header,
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
        convert_with_formats(&s, &commit, f.as_ref()).unwrap().0
    });
    assert!(peak < 500 * MIB, "import peaked at {} MiB", peak / MIB);
    let _ = std::fs::remove_dir_all(&dir);
    let back = Grid::from_content(&back).unwrap();
    assert_eq!(back.merges, g.merges);
    assert!(back.cells == g.cells, "every cell comes back");
}
