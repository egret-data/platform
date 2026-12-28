//! The order of writing that a sheet with connected tables needs, with the memory it takes: the
//! sheet's own worksheet is added first and written last, after the worksheets of its tables.
//! Own test binary, as `g7b_export_memory.rs`: it swaps in a counting allocator and reads the peak
//! of live bytes. Run with `--no-capture` for the numbers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use calamine::{open_workbook, Data, Reader, Xlsx};
use rust_xlsxwriter::Workbook;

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

const MIB: usize = 1024 * 1024;

fn measured<T>(what: &str, f: impl FnOnce() -> T) -> (T, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t = std::time::Instant::now();
    let out = f();
    let peak = PEAK.load(Ordering::Relaxed) - base;
    println!("{what}: {:?}, peak {} KiB", t.elapsed(), peak / 1024);
    (out, peak)
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let base =
            option_env!("CARGO_TARGET_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let dir = base.join(format!("export-tables-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `tables` worksheets of `rows` rows by 8 columns, half of them text that is never the same
/// twice, then the main worksheet, which was added before them.
fn write(path: &std::path::Path, tables: usize, rows: u32) {
    let mut wb = Workbook::new();
    wb.set_tempdir(path.parent().unwrap()).unwrap();
    let ws = wb.add_worksheet_with_constant_memory().unwrap();
    ws.set_name("Main").unwrap();
    for t in 1..=tables {
        let ws = wb.add_worksheet_with_constant_memory().unwrap();
        ws.set_name(format!("Table {t}")).unwrap();
        for r in 0..rows {
            for c in 0..8u16 {
                if c % 2 == 0 {
                    ws.write_string(r, c, format!("t{t} r{r} c{c} text of its own"))
                } else {
                    ws.write_number(r, c, f64::from(r) + f64::from(c) / 10.0)
                }
                .unwrap();
            }
        }
    }
    let ws = wb.worksheet_from_index(0).unwrap();
    for r in 0..1_000u32 {
        ws.write_string(r, 0, format!("main {r}")).unwrap();
    }
    wb.save(path).unwrap();
}

#[test]
fn table_worksheets_are_written_before_the_main_one_in_constant_memory() {
    let dir = Dir::new();
    let small = dir.0.join("small.xlsx");
    let (_, peak_small) = measured("2 tables of 2,000 rows", || write(&small, 2, 2_000));
    let big = dir.0.join("big.xlsx");
    let (_, peak_big) = measured("2 tables of 250,000 rows", || write(&big, 2, 250_000));
    println!(
        "file: {} MiB",
        std::fs::metadata(&big).unwrap().len() as usize / MIB
    );
    assert!(
        peak_big < peak_small + 2 * MIB,
        "125 times the rows took {} KiB more",
        (peak_big.saturating_sub(peak_small)) / 1024
    );

    // The main worksheet is the first and the one that opens.
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&big).unwrap()).unwrap();
    let mut book = String::new();
    zip.by_name("xl/workbook.xml")
        .unwrap()
        .read_to_string(&mut book)
        .unwrap();
    assert!(!book.contains("activeTab"), "{book}");
    let mut back: Xlsx<_> = open_workbook(&big).unwrap();
    assert_eq!(back.sheet_names(), ["Main", "Table 1", "Table 2"]);
    let main = back.worksheet_range("Main").unwrap();
    assert_eq!(main.height(), 1_000);
    assert_eq!(main.get((999, 0)), Some(&Data::String("main 999".into())));
    for t in 1..=2 {
        let rows = back.worksheet_range(&format!("Table {t}")).unwrap();
        assert_eq!(rows.height(), 250_000);
        for r in [0u32, 1, 124_999, 249_999] {
            let want = format!("t{t} r{r} c6 text of its own");
            assert_eq!(rows.get_value((r, 6)), Some(&Data::String(want)));
            let want = Data::Float(f64::from(r) + 0.7);
            assert_eq!(rows.get_value((r, 7)), Some(&want));
        }
    }
    // The library leaves no temp file behind.
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
}
