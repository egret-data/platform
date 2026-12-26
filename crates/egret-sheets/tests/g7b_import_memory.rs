//! G7b: an XLSX part that is one endless run without a tag (400 MB of spaces deflate to a few
//! hundred KB) is refused while it is read, not after an XML reader has collected it. Own test
//! binary: it swaps in a counting allocator. Run with `--no-capture` for the numbers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use egret_sheets::import::{read_xlsx_with_formats, ImportError, Limits, RawCell, RawSheet};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let now = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if !p.is_null() {
            grew(l.size());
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

/// The counter is the process's: one measurement at a time under `cargo test` too.
static ONE: Mutex<()> = Mutex::new(());

const MIB: usize = 1024 * 1024;
const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RNS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PNS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// `before`, `pad` repeated to `mib` MiB, `after`.
struct Part {
    before: String,
    pad: &'static [u8],
    mib: usize,
    after: String,
}

fn part(before: &str, pad: &'static [u8], mib: usize, after: &str) -> Part {
    Part {
        before: before.into(),
        pad,
        mib,
        after: after.into(),
    }
}

fn plain(xml: &str) -> Part {
    part(xml, b"", 0, "")
}

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A workbook of two worksheets, `Data` (read) and `Other`, written straight to disk.
fn book(name: &str, data: &Part, other: &Part, strings: &Part) -> Tmp {
    let path = std::env::temp_dir().join(format!("egret-g7b-mem-{}-{name}", std::process::id()));
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(1));
    let rels = plain(&format!(
        r#"<Relationships xmlns="{PNS}"><Relationship Id="rId1" Type="{RNS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    ));
    let workbook = plain(&format!(
        r#"<workbook xmlns="{NS}" xmlns:r="{RNS}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/><sheet name="Other" sheetId="2" r:id="rId2"/></sheets></workbook>"#
    ));
    let workbook_rels = plain(&format!(
        r#"<Relationships xmlns="{PNS}"><Relationship Id="rId1" Type="{RNS}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{RNS}/worksheet" Target="/xl/worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{RNS}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
    ));
    // The sheets come before the parts that name them, as a hostile file may have it.
    for (name, p) in [
        ("xl/worksheets/sheet1.xml", data),
        ("xl/worksheets/sheet2.xml", other),
        ("xl/sharedStrings.xml", strings),
        ("_rels/.rels", &rels),
        ("xl/workbook.xml", &workbook),
        ("xl/_rels/workbook.xml.rels", &workbook_rels),
    ] {
        z.start_file(name, opts).unwrap();
        z.write_all(p.before.as_bytes()).unwrap();
        let block = p.pad.repeat(MIB / p.pad.len().max(1));
        for _ in 0..p.mib {
            z.write_all(&block).unwrap();
        }
        z.write_all(p.after.as_bytes()).unwrap();
    }
    z.finish().unwrap();
    Tmp(path)
}

fn sheet(rows: &str) -> Part {
    plain(&format!(
        r#"<worksheet xmlns="{NS}"><sheetData>{rows}</sheetData></worksheet>"#
    ))
}

fn strings(items: &str) -> Part {
    plain(&format!(r#"<sst xmlns="{NS}">{items}</sst>"#))
}

const ONE_CELL: &str = r#"<row r="1"><c r="A1"><v>1</v></c></row>"#;

fn read(f: &Tmp, what: &str) -> (Result<RawSheet, ImportError>, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t = Instant::now();
    let r = read_xlsx_with_formats(&f.0, None, &Limits::new(100, 200_000)).map(|(_, s, _)| s);
    let peak = PEAK.load(Ordering::Relaxed) - base;
    println!(
        "{what}: {} KiB file, {:?}, peak {} MiB",
        std::fs::metadata(&f.0).unwrap().len() / 1024,
        t.elapsed(),
        peak / MIB
    );
    (r, peak)
}

/// Every place a run can hide in, 48 MiB each: far over the limit, and held whole it would show.
#[test]
fn a_run_without_a_tag_is_refused_before_it_fills_the_memory() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let open = format!(r#"<worksheet xmlns="{NS}"><sheetData>"#);
    let end = format!("{ONE_CELL}</sheetData></worksheet>");
    let text = r#"<row r="1"><c r="A1" t="inlineStr"><is>"#;
    let text_end = "</is></c></row></sheetData></worksheet>";
    let run = |a: &str, pad, b: &str| part(&format!("{open}{a}"), pad, 48, b);
    let cases = [
        ("spaces between cells", run("", b" ", &end)),
        (
            "spaces inside a tag",
            run("<row r=\"1\"", b" ", "/></sheetData></worksheet>"),
        ),
        (
            "an attribute of angle brackets",
            run("<row x=\"", b"<>", "\"/></sheetData></worksheet>"),
        ),
        (
            "a comment of tags",
            run("<!--", b"<a>", &format!("-->{end}")),
        ),
        (
            "character data of tags",
            run("<![CDATA[", b"<a>", &format!("]]>{end}")),
        ),
        (
            "one text",
            run(&format!("{text}<t>"), b"x", &format!("</t>{text_end}")),
        ),
        (
            "one text in small pieces",
            run(text, b"<r><t>abcdefghijklmnopqrstuvwxyz</t></r>", text_end),
        ),
        (
            "one text of entities",
            run(&format!("{text}<t>"), b"&amp;", &format!("</t>{text_end}")),
        ),
        (
            "spaces after the cells",
            part(&format!("{open}{end}"), b" ", 48, ""),
        ),
    ];
    let none = strings("");
    for (i, (what, data)) in cases.iter().enumerate() {
        let f = book(&format!("run{i}"), data, &sheet(ONE_CELL), &none);
        let (r, peak) = read(&f, what);
        assert_eq!(r.err(), Some(ImportError::format()), "{what}");
        assert!(peak < 24 * MIB, "{what}: peaked at {} MiB", peak / MIB);
    }
    // A sheet that is not the one read, and the shared strings.
    let one = sheet(ONE_CELL);
    let f = book("other", &one, &cases[0].1, &none);
    let (r, peak) = read(&f, "another worksheet");
    assert_eq!(r.err(), Some(ImportError::format()));
    assert!(peak < 24 * MIB, "another worksheet: {} MiB", peak / MIB);
    let sst = part(&format!(r#"<sst xmlns="{NS}">"#), b" ", 48, "</sst>");
    let f = book("sst", &one, &one, &sst);
    let (r, peak) = read(&f, "shared strings");
    assert_eq!(r.err(), Some(ImportError::format()));
    assert!(peak < 24 * MIB, "shared strings: {} MiB", peak / MIB);
}

/// What real files hold is far under the limit: the longest text Excel stores, every character
/// escaped, a longer one of another program (cut, with the notice), rich text, and a pretty-printed
/// sheet.
#[test]
fn long_texts_still_import() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let longest = "ệ".repeat(32_767);
    let escaped = "&#7879;".repeat(32_767);
    let million = "x".repeat(1_000_000);
    let rich: String = (0..5_000)
        .map(|i| {
            format!(r#"<r><rPr><b/><sz val="11"/><color rgb="FFFF0000"/></rPr><t>{i:05}</t></r>"#)
        })
        .collect();
    let sst = strings(&format!(
        "<si><t>{longest}</t></si><si><t>{escaped}</t></si><si><t>{million}</t></si><si>{rich}</si>"
    ));
    let gap = format!("\n{}", " ".repeat(200));
    let cells: String = (0..4)
        .map(|i| {
            format!(
                r#"{gap}<c r="{}1" t="s">{gap}<v>{i}</v>{gap}</c>"#,
                ["A", "B", "C", "D"][i]
            )
        })
        .collect();
    let f = book(
        "long",
        &sheet(&format!(r#"{gap}<row r="1">{cells}{gap}</row>{gap}"#)),
        &sheet(ONE_CELL),
        &sst,
    );
    let (r, _) = read(&f, "long texts");
    let s = r.expect("reads");
    let len = |c: usize| match &s.rows[0][c] {
        RawCell::Text(t) => t.chars().count(),
        x => panic!("column {c}: {x:?}"),
    };
    assert_eq!(
        [len(0), len(1), len(2), len(3)],
        [32_767, 32_767, 32_767, 25_000]
    );
}

/// Every cell gets its own copy of a shared string, so a small file can hold gigabytes of text.
#[test]
fn one_string_used_by_very_many_cells_is_refused_at_128_mib() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let sst = strings(&format!("<si><t>{}</t></si>", "x".repeat(32_767)));
    let used = |n: usize| {
        let rows: String = (1..=n)
            .map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#))
            .collect();
        book(&format!("copies{n}"), &sheet(&rows), &sheet(ONE_CELL), &sst)
    };
    let (r, _) = read(&used(4_000), "125 MiB of copies");
    assert_eq!(r.expect("reads").rows.len(), 4_000);
    let (r, peak) = read(&used(200_000), "6.5 GB of copies");
    assert_eq!(r.err(), Some(ImportError::format()));
    assert!(peak < 200 * MIB, "peaked at {} MiB", peak / MIB);
}
