//! S4 B5: import parser and type detection (spec §5.2, §5.3, product AC §6.8).
//! Fixtures come from `tests/fixtures/import/make_fixtures.py`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::NaiveDate;
use egret_sheets::import::{
    convert, detect, read_csv, read_xlsx, sniff, CsvOpts, DateOrder, Detected, Format,
    ImportColumnType as T, ImportCommit, ImportCommitColumn, ImportError, ImportWarning,
    ImportWarningCode as W, Limits, RawCell, RawSheet, SheetContent, MAX_TEXT_CHARS,
    NO_ROWS_MESSAGE,
};
use proptest::prelude::*;

const NFC_NAME: &str = "Nguy\u{1ec5}n V\u{103}n \u{1ea2}";
const NFD_NAME: &str = "Nguye\u{302}\u{303}n Va\u{306}n A\u{309}";
const NFC_CITY: &str = "H\u{e0} N\u{1ed9}i";
const NFD_CITY: &str = "Ha\u{300} No\u{323}\u{302}i";

fn fx(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/import")
        .join(name)
}

fn lim() -> Limits {
    Limits::new(100, 200_000)
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

/// A temp file holding `bytes`, removed on drop.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn tmp(bytes: &[u8]) -> Tmp {
    let p = std::env::temp_dir().join(format!(
        "egret-s4b5-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&p, bytes).expect("write temp file");
    Tmp(p)
}

fn csv(text: &str) -> RawSheet {
    csv_bytes(text.as_bytes())
}
fn csv_bytes(bytes: &[u8]) -> RawSheet {
    let t = tmp(bytes);
    read_csv(&t.0, &CsvOpts::default(), &lim()).expect("csv reads")
}

fn commit_of(det: &Detected) -> ImportCommit {
    ImportCommit {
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
        tab_name: "Imported".into(),
    }
}

/// Detect, commit with the detected types, and convert.
fn import(sheet: &RawSheet) -> (Detected, SheetContent, Vec<ImportWarning>) {
    let det = detect(sheet);
    let (content, warnings) = convert(sheet, &commit_of(&det)).expect("convert");
    (det, content, warnings)
}

/// (input, number format) of a stored cell.
fn cell(c: &SheetContent, r: u32, col: u32) -> Option<(String, Option<String>)> {
    let (_, _, input, sid) = c.cells.iter().find(|x| x.0 == r && x.1 == col)?;
    let fmt = c
        .styles
        .iter()
        .find(|s| s.id == *sid)
        .and_then(|s| s.num_fmt.clone());
    Some((input.clone(), fmt))
}
fn input(c: &SheetContent, r: u32, col: u32) -> String {
    cell(c, r, col).map(|x| x.0).unwrap_or_default()
}

fn types(det: &Detected) -> Vec<T> {
    det.columns.iter().map(|c| c.detected).collect()
}

fn has(ws: &[ImportWarning], code: W) -> bool {
    ws.iter().any(|w| w.code == code)
}

fn d(y: i32, m: u32, day: u32) -> RawCell {
    RawCell::Date(
        NaiveDate::from_ymd_opt(y, m, day)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap(),
        false,
    )
}

// ---------------------------------------------------------------- AC §6.8: XLSX

#[test]
fn xlsx_vi_fixture_types_dates_decimals_and_exact_text() {
    let (infos, sheet) = read_xlsx(&fx("import_vi.xlsx"), None, &lim()).expect("reads");
    assert_eq!(
        infos
            .iter()
            .map(|i| (i.name.as_str(), i.hidden))
            .collect::<Vec<_>>(),
        vec![("Secret", true), ("Data", false), ("Leap", false)]
    );
    // The first *visible* sheet is the default.
    assert_eq!(sheet.name, "Data");
    assert_eq!(sheet.format, Format::Xlsx);
    assert_eq!(sheet.rows[1][2], d(2024, 2, 28));
    assert_eq!(sheet.rows[2][2], d(2024, 2, 29));
    assert_eq!(sheet.rows[3][2], d(1900, 3, 1));
    // Text kept byte-exact: NFC stays NFC, NFD stays NFD.
    assert_eq!(sheet.rows[1][0], RawCell::Text(NFC_NAME.into()));
    assert_eq!(sheet.rows[2][0], RawCell::Text(NFD_NAME.into()));
    assert_eq!(sheet.rows[1][1], RawCell::Text(NFC_CITY.into()));
    assert_eq!(sheet.rows[2][1], RawCell::Text(NFD_CITY.into()));

    let (det, content, _) = import(&sheet);
    assert!(det.header);
    assert_eq!(
        det.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["Name", "City", "Date", "Amount", "Code", "Rate"]
    );
    assert_eq!(
        types(&det),
        [T::Text, T::Text, T::Date, T::Number, T::Text, T::Percent]
    );
    // Header row, then data. Dates are serials with a date format.
    assert_eq!(input(&content, 0, 0), "Name");
    assert_eq!(
        cell(&content, 1, 2),
        Some(("45350".into(), Some("yyyy-mm-dd".into())))
    );
    assert_eq!(input(&content, 2, 2), "45351");
    assert_eq!(input(&content, 3, 2), "61");
    assert_eq!(input(&content, 1, 3), "0.1");
    assert_eq!(input(&content, 2, 3), "1234.5678");
    assert_eq!(input(&content, 3, 3), "0", "-0 is stored as 0");
    assert_eq!(input(&content, 1, 0), NFC_NAME);
    assert_eq!(input(&content, 2, 0), NFD_NAME);
    assert_eq!(input(&content, 1, 1), NFC_CITY);
    assert_eq!(input(&content, 2, 1), NFD_CITY);
    assert_eq!(input(&content, 1, 4), "'00123", "a code stays text");
    let (rate, fmt) = cell(&content, 1, 5).unwrap();
    assert_eq!(rate, "0.125");
    assert!(fmt.unwrap().contains('%'), "percent keeps a percent format");
}

#[test]
fn xlsx_1904_fixture_gives_the_same_dates() {
    let (_, sheet) = read_xlsx(&fx("import_1904.xlsx"), None, &lim()).expect("reads");
    assert_eq!(sheet.rows[1][2], d(2024, 2, 28));
    assert_eq!(sheet.rows[2][2], d(2024, 2, 29));
    assert_eq!(sheet.rows[3][2], d(1900, 3, 1));
    let (_, content, _) = import(&sheet);
    assert_eq!(input(&content, 1, 2), "45350");
    assert_eq!(input(&content, 3, 2), "61");
}

#[test]
fn xlsx_named_sheet_and_unknown_sheet() {
    let (_, sheet) = read_xlsx(&fx("import_vi.xlsx"), Some("Leap"), &lim()).expect("reads");
    assert_eq!(sheet.name, "Leap");
    assert!(matches!(
        read_xlsx(&fx("import_vi.xlsx"), Some("Nope"), &lim()),
        Err(ImportError::Format(_))
    ));
}

// ---------------------------------------------------------------- CSV

#[test]
fn csv_utf8_bom_is_stripped() {
    let mut b = b"\xEF\xBB\xBFName,Amount\r\n".to_vec();
    b.extend_from_slice(format!("{NFD_NAME},1.5\r\n").as_bytes());
    let s = csv_bytes(&b);
    assert_eq!(s.rows[0][0], RawCell::Text("Name".into()));
    assert_eq!(s.rows[1][0], RawCell::Text(NFD_NAME.into()));
    assert_eq!(s.encoding.as_deref(), Some("UTF-8"));
    assert_eq!(s.format, Format::Csv);
}

#[test]
fn csv_utf16le_bom_fixture() {
    let t = read_csv(&fx("utf16.csv"), &CsvOpts::default(), &lim()).expect("reads");
    assert_eq!(t.encoding.as_deref(), Some("UTF-16LE"));
    assert_eq!(t.rows[1][0], RawCell::Text(NFC_NAME.into()));
    assert_eq!(t.rows[2][1], RawCell::Text(NFD_CITY.into()));
    let (det, content, _) = import(&t);
    assert_eq!(types(&det), [T::Text, T::Text, T::Number]);
    assert_eq!(input(&content, 1, 2), "1.5");
}

#[test]
fn csv_utf16be_bom() {
    let mut b = vec![0xFE, 0xFF];
    for u in "a,b\n1,x\n".encode_utf16() {
        b.extend_from_slice(&u.to_be_bytes());
    }
    let s = csv_bytes(&b);
    assert_eq!(s.encoding.as_deref(), Some("UTF-16BE"));
    assert_eq!(s.rows[1][1], RawCell::Text("x".into()));
}

#[test]
fn csv_windows_1258_fixture() {
    let s = read_csv(&fx("cp1258.csv"), &CsvOpts::default(), &lim()).expect("reads");
    assert_eq!(s.encoding.as_deref(), Some("windows-1258"));
    assert_eq!(s.rows[1][0], RawCell::Text("Nguy\u{ea}\u{303}n".into()));
    assert_eq!(
        s.rows[1][1],
        RawCell::Text("Ha\u{300} N\u{f4}\u{323}i".into())
    );
}

#[test]
fn csv_semicolon_vn_decimal_comma_percent_and_dmy_dates() {
    let s = read_csv(&fx("semicolon_vn.csv"), &CsvOpts::default(), &lim()).expect("reads");
    assert_eq!(s.delimiter, Some(';'));
    let (det, content, _) = import(&s);
    assert_eq!(det.decimal_sep, ',');
    assert_eq!(det.date_order, DateOrder::Dmy);
    assert!(!det.date_order_certain, "every part ≤ 12: dmy by default");
    assert_eq!(types(&det), [T::Text, T::Number, T::Date, T::Percent]);
    assert_eq!(input(&content, 1, 1), "1234.5");
    assert_eq!(input(&content, 2, 1), "12.25");
    assert_eq!(input(&content, 3, 1), "-3");
    // 03/04/2026 read day first = 2026-04-03 = serial 46115.
    assert_eq!(
        cell(&content, 1, 2),
        Some(("46115".into(), Some("yyyy-mm-dd".into())))
    );
    let (p, fmt) = cell(&content, 1, 3).unwrap();
    assert_eq!(p, "0.125");
    assert!(fmt.unwrap().ends_with('%'));
    assert_eq!(input(&content, 3, 3), "1");
}

#[test]
fn csv_quoted_newlines_quotes_and_commas() {
    let s = read_csv(&fx("quoted_newlines.csv"), &CsvOpts::default(), &lim()).expect("reads");
    assert_eq!(s.rows.len(), 4);
    assert_eq!(s.rows[1][1], RawCell::Text("line one\nline two".into()));
    assert_eq!(s.rows[2][1], RawCell::Text("say \"hi\"".into()));
    assert_eq!(s.rows[3][1], RawCell::Text("a,b".into()));
}

#[test]
fn csv_cr_lf_crlf_and_ragged_rows_padded() {
    let s = csv("a,b,c\r1\n2,x\r\n3,y,z,extra\n");
    assert_eq!(s.rows.len(), 4);
    assert!(
        s.rows.iter().all(|r| r.len() == 4),
        "padded to the widest row"
    );
    assert_eq!(s.rows[1][0], RawCell::Text("1".into()));
    assert_eq!(s.rows[1][1], RawCell::Empty);
    assert_eq!(s.rows[3][3], RawCell::Text("extra".into()));
}

#[test]
fn csv_tab_delimiter_is_tsv() {
    let s = csv("a\tb\n1\t2\n3\t4\n");
    assert_eq!(s.delimiter, Some('\t'));
    assert_eq!(s.format, Format::Tsv);
    assert_eq!(s.rows[2][1], RawCell::Text("4".into()));
}

#[test]
fn csv_pipe_delimiter_and_override() {
    let s = csv("a|b\n1|2\n");
    assert_eq!(s.delimiter, Some('|'));
    let t = tmp(b"a;b\n1;2\n");
    let forced = read_csv(
        &t.0,
        &CsvOpts {
            delimiter: Some(b','),
            ..Default::default()
        },
        &lim(),
    )
    .unwrap();
    assert_eq!(forced.rows[0][0], RawCell::Text("a;b".into()));
}

#[test]
fn whitespace_cells_are_blank() {
    let s = csv("a,b\n  ,x\n");
    assert_eq!(s.rows[1][0], RawCell::Empty);
}

#[test]
fn date_order_all_small_parts_defaults_to_dmy() {
    let det = detect(&csv("d\n03/04/2026\n05/06/2026\n"));
    assert_eq!(
        (det.date_order, det.date_order_certain),
        (DateOrder::Dmy, false)
    );
    assert_eq!(types(&det), [T::Date]);
}

#[test]
fn date_order_first_part_over_12_is_dmy_certain() {
    let s = csv("d\n03/04/2026\n13/04/2026\n");
    let (det, content, _) = import(&s);
    assert_eq!(
        (det.date_order, det.date_order_certain),
        (DateOrder::Dmy, true)
    );
    // 13/04/2026 = 2026-04-13 = 46125.
    assert_eq!(input(&content, 2, 0), "46125");
}

#[test]
fn date_order_second_part_over_12_is_mdy() {
    let s = csv("d\n03/04/2026\n04/13/2026\n");
    let (det, content, _) = import(&s);
    assert_eq!(
        (det.date_order, det.date_order_certain),
        (DateOrder::Mdy, true)
    );
    // 03/04/2026 month first = 2026-03-04 = 46085.
    assert_eq!(input(&content, 1, 0), "46085");
}

#[test]
fn iso_dates_and_datetimes() {
    let s = csv("d,t\n2024-02-28,2024-02-28 13:30\n2024-02-29,2024-02-29T06:00:00\n");
    let (det, content, _) = import(&s);
    assert_eq!(types(&det), [T::Date, T::Datetime]);
    assert_eq!(input(&content, 1, 0), "45350");
    let (v, fmt) = cell(&content, 1, 1).unwrap();
    assert_eq!(v, "45350.5625");
    assert_eq!(fmt.as_deref(), Some("yyyy-mm-dd hh:mm:ss"));
}

// ---------------------------------------------------------------- security and limits

#[test]
fn formula_text_is_imported_as_text() {
    let s = csv("link,calc\n\"=HYPERLINK(\"\"http://x\"\",\"\"click\"\")\",=1+1\n");
    let (det, content, _) = import(&s);
    assert_eq!(types(&det), [T::Text, T::Text]);
    assert_eq!(input(&content, 1, 0), "'=HYPERLINK(\"http://x\",\"click\")");
    assert_eq!(input(&content, 1, 1), "'=1+1");
    // Even when the user insists on a number, `=` text never becomes a formula.
    let mut commit = commit_of(&det);
    commit.columns[1].r#type = T::Number;
    let (forced, warnings) = convert(&s, &commit).unwrap();
    assert_eq!(input(&forced, 1, 1), "'=1+1");
    assert!(has(&warnings, W::ImportTypeMismatch));
    assert!(forced.cells.iter().all(|c| !c.2.starts_with('=')));
}

#[test]
fn formulas_fixture_gives_cached_values_and_a_warning() {
    let (_, s) = read_xlsx(&fx("formulas.xlsx"), None, &lim()).expect("reads");
    assert!(has(&s.warnings, W::FormulasAsValues));
    assert_eq!(s.rows[1][1], RawCell::Number(4.0, None));
    assert_eq!(s.rows[1][2], RawCell::Text("two".into()));
    assert_eq!(s.rows[2][2], RawCell::Error("#DIV/0!".into()));
    let (_, content, _) = import(&s);
    assert!(content.cells.iter().all(|c| !c.2.starts_with('=')));
    assert_eq!(input(&content, 2, 1), "6");
}

#[test]
fn merged_fixture_keeps_the_top_left_value_only() {
    let (_, s) = read_xlsx(&fx("merged.xlsx"), None, &lim()).expect("reads");
    assert!(has(&s.warnings, W::MergedCells));
    assert_eq!(s.rows[0][0], RawCell::Text("Region".into()));
    assert_eq!(s.rows[0][1], RawCell::Empty);
    assert_eq!(s.rows[1][0], RawCell::Empty);
    assert_eq!(s.rows[1][1], RawCell::Empty);
    assert_eq!(s.rows[2][1], RawCell::Text("East".into()));
}

#[test]
fn zip_bomb_is_refused() {
    let small = Limits::new(1, 200_000); // 10 MB inflated budget; the bomb inflates to 40 MB
    let size = std::fs::metadata(fx("bomb.xlsx")).unwrap().len();
    assert!(size <= 50 * 1024, "bomb.xlsx stays small on disk: {size}");
    assert!(matches!(
        read_xlsx(&fx("bomb.xlsx"), None, &small),
        Err(ImportError::Format(_))
    ));
}

#[test]
fn zip_bomb_with_lying_sizes_is_refused() {
    // Patch every declared uncompressed size to 100 bytes: the guard counts real bytes.
    let mut b = std::fs::read(fx("bomb.xlsx")).unwrap();
    let mut i = 0;
    while i + 30 < b.len() {
        if b[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
            b[i + 22..i + 26].copy_from_slice(&100u32.to_le_bytes());
        } else if b[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] {
            b[i + 24..i + 28].copy_from_slice(&100u32.to_le_bytes());
        }
        i += 1;
    }
    let t = tmp(&b);
    assert!(read_xlsx(&t.0, None, &Limits::new(1, 200_000)).is_err());
}

#[test]
fn xls_biff_and_encrypted_xlsx_are_refused() {
    let cfb = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 0, 0, 0];
    assert!(matches!(sniff(&cfb), Err(ImportError::Format(_))));
    let biff2 = [0x09, 0x00, 0x04, 0x00, 0x02, 0x00, 0x10, 0x00];
    assert!(matches!(sniff(&biff2), Err(ImportError::Format(_))));
    let t = tmp(&cfb);
    assert!(matches!(
        read_xlsx(&t.0, None, &lim()),
        Err(ImportError::Format(_))
    ));
    assert!(matches!(
        read_csv(&t.0, &CsvOpts::default(), &lim()),
        Err(ImportError::Format(_))
    ));
}

#[test]
fn zip_without_workbook_xml_is_refused() {
    // A zip that is not an xlsx (e.g. .xlsb / .ods): reuse a CSV fixture's bytes inside one.
    let mut b = std::fs::read(fx("merged.xlsx")).unwrap();
    // Rename every `xl/workbook.xml` entry so the part is missing.
    let needle = b"xl/workbook.xml";
    let mut i = 0;
    while i + needle.len() <= b.len() {
        if &b[i..i + needle.len()] == needle {
            b[i..i + needle.len()].copy_from_slice(b"xl/workbook.bin");
        }
        i += 1;
    }
    let t = tmp(&b);
    assert!(matches!(
        read_xlsx(&t.0, None, &lim()),
        Err(ImportError::Format(_))
    ));
}

#[test]
fn sniff_formats() {
    assert_eq!(sniff(b"PK\x03\x04rest"), Ok(Format::Xlsx));
    assert_eq!(sniff(b"a,b\n1,2\n"), Ok(Format::Csv));
    assert_eq!(sniff(&[0xFF, 0xFE, b'a', 0]), Ok(Format::Csv));
    assert_eq!(sniff(b""), Err(ImportError::Format(NO_ROWS_MESSAGE)));
    assert!(sniff(b"\x7fELF\x02\x01\x01\x00\x00").is_err());
}

#[test]
fn long_text_is_truncated_with_a_warning() {
    let long = "x".repeat(40_000);
    let s = csv(&format!("t\n{long}\n"));
    match &s.rows[1][0] {
        RawCell::Text(t) => assert_eq!(t.chars().count(), MAX_TEXT_CHARS),
        other => panic!("not text: {other:?}"),
    }
    assert!(has(&s.warnings, W::TextTruncated));
}

#[test]
fn serial_60_in_1900_system_is_the_fake_leap_day() {
    let (_, s) = read_xlsx(&fx("import_vi.xlsx"), Some("Leap"), &lim()).expect("reads");
    assert!(has(&s.warnings, W::FakeLeapDay));
    assert_eq!(s.rows[1][0], RawCell::Error("#VALUE!".into()));
    assert_eq!(s.rows[2][0], d(1900, 2, 28));
}

#[test]
fn too_many_cells_is_refused_with_the_full_count() {
    let t = tmp(b"a,b,c\n1,2,3\n4,5,6\n7,8,9\n");
    let mut l = lim();
    l.max_cells = 10;
    assert_eq!(
        read_csv(&t.0, &CsvOpts::default(), &l),
        Err(ImportError::TooManyCells {
            cells: 12,
            limit: 10
        })
    );
    let err = read_xlsx(&fx("import_vi.xlsx"), None, &l).unwrap_err();
    assert_eq!(
        err,
        ImportError::TooManyCells {
            cells: 24,
            limit: 10
        }
    );
    assert_eq!(
        ImportError::TooManyCells { cells: 1_250_000, limit: 200_000 }.message(),
        "This sheet has 1,250,000 filled cells; a workbook holds 200,000. Import fewer rows or columns."
    );
}

#[test]
fn preview_keeps_the_first_rows_and_warns_instead_of_refusing() {
    let t = tmp(b"a,b,c\n1,2,3\n4,5,6\n7,8,9\n");
    let mut l = lim();
    l.max_cells = 10;
    l.keep_rows = Some(2);
    let s = read_csv(&t.0, &CsvOpts::default(), &l).expect("preview reads");
    assert_eq!(s.rows.len(), 2);
    assert_eq!((s.total_rows, s.cells), (4, 12));
    assert!(has(&s.warnings, W::TooManyCells));
}

#[test]
fn too_many_columns_or_sparse_rows_are_refused() {
    let wide = ",".repeat(5_000) + "x\n";
    let t = tmp(wide.as_bytes());
    let err = read_csv(&t.0, &CsvOpts::default(), &lim()).unwrap_err();
    assert_eq!(
        err,
        ImportError::TooBig {
            rows: 1,
            cols: 5_001,
            max_rows: 100_000,
            max_cols: 702
        }
    );
    assert_eq!(err.code(), "import_too_many_cells");
    // Rows past the grid.
    let mut l = lim();
    l.max_rows = 3;
    let t = tmp(b"a\n1\n2\n3\n");
    assert!(matches!(
        read_csv(&t.0, &CsvOpts::default(), &l),
        Err(ImportError::TooBig { rows: 4, .. })
    ));
    // A sparse sheet whose padding would dwarf its filled cells: 1,500 filled cells, each at
    // column 701, need 1,051,500 slots (over the 1,000,000 floor of `max_slots`).
    let sparse: String = (0..1_500)
        .map(|_| format!("{}x\n", ",".repeat(700)))
        .collect();
    let t = tmp(sparse.as_bytes());
    assert_eq!(
        read_csv(&t.0, &CsvOpts::default(), &lim()),
        Err(ImportError::TooBig {
            rows: 1_500,
            cols: 701,
            max_rows: 100_000,
            max_cols: 702
        })
    );
}

#[test]
fn file_over_the_size_limit_is_too_large() {
    let t = tmp(&vec![b'a'; 2 * 1024 * 1024]);
    let l = Limits::new(1, 200_000);
    assert!(matches!(
        read_csv(&t.0, &CsvOpts::default(), &l),
        Err(ImportError::TooLarge { .. })
    ));
    assert!(matches!(
        read_xlsx(&t.0, None, &l),
        Err(ImportError::TooLarge { .. })
    ));
}

#[test]
fn expired_deadline_is_a_timeout() {
    let t = tmp(b"a\n1\n");
    let mut l = lim();
    l.deadline = Some(std::time::Instant::now());
    assert_eq!(
        read_csv(&t.0, &CsvOpts::default(), &l),
        Err(ImportError::Timeout)
    );
}

// ---------------------------------------------------------------- edge cases

#[test]
fn header_guess_false_when_row_one_is_all_numbers() {
    let det = detect(&csv("1,2\n3,4\n"));
    assert!(!det.header);
    assert_eq!(
        det.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
}

#[test]
fn duplicate_header_names_are_numbered() {
    let det = detect(&csv("Region,Region,region,\n1,2,3,4\n"));
    assert_eq!(
        det.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["Region", "Region (2)", "region (3)", "D"]
    );
}

#[test]
fn empty_file_has_no_rows() {
    for bytes in [&b""[..], b"\xEF\xBB\xBF", b"\r\n\r\n", b"  \n"] {
        let t = tmp(bytes);
        assert_eq!(
            read_csv(&t.0, &CsvOpts::default(), &lim()),
            Err(ImportError::Format(NO_ROWS_MESSAGE)),
            "{bytes:?}"
        );
    }
}

#[test]
fn boolean_column_any_case() {
    let (det, content, _) = import(&csv("ok\nTRUE\nfalse\nTrue\n"));
    assert_eq!(types(&det), [T::Boolean]);
    assert_eq!(input(&content, 2, 0), "FALSE");
    assert_eq!(input(&content, 3, 0), "TRUE");
}

#[test]
fn exponent_is_a_number_and_phone_numbers_are_text() {
    let (det, content, _) = import(&csv(
        "n,phone,big\n1e5,+84912345678,1234567890123456789\n2,+84987654321,1\n",
    ));
    assert_eq!(types(&det), [T::Number, T::Text, T::Text]);
    assert_eq!(input(&content, 1, 0), "100000");
    assert_eq!(input(&content, 1, 1), "'+84912345678");
}

#[test]
fn leading_zero_column_is_text() {
    let (det, content, _) = import(&csv("code,n\n00123,1\n456,2\n"));
    assert_eq!(types(&det), [T::Text, T::Number]);
    assert_eq!(input(&content, 1, 0), "'00123");
    assert_eq!(input(&content, 2, 0), "'456");
}

#[test]
fn percent_with_decimal_comma() {
    let (det, content, _) = import(&csv("p;q\n12,5%;1,5\n3%;2,25\n"));
    assert_eq!(det.decimal_sep, ',');
    assert_eq!(types(&det), [T::Percent, T::Number]);
    assert_eq!(input(&content, 1, 0), "0.125");
    assert_eq!(input(&content, 2, 1), "2.25");
}

#[test]
fn thousands_separators_with_decimal_point() {
    let (det, content, _) = import(&csv("n\n\"1,234.5\"\n\"2,000,000\"\n"));
    assert_eq!(det.decimal_sep, '.');
    assert_eq!(types(&det), [T::Number]);
    assert_eq!(input(&content, 1, 0), "1234.5");
    assert_eq!(input(&content, 2, 0), "2000000");
}

#[test]
fn not_numbers_stay_text() {
    // `inf`, `NaN`, `1.2.3`, `0x10`, `12abc` must never parse as numbers.
    let (det, _, _) = import(&csv("a\ninf\n"));
    assert_eq!(types(&det), [T::Text]);
    for v in ["NaN", "1.2.3", "0x10", "12abc", "1e", "--1", "+"] {
        let det = detect(&csv(&format!("a\n{v}\n")));
        assert_eq!(types(&det), [T::Text], "{v}");
    }
}

#[test]
fn mixed_column_is_text_and_a_forced_type_counts_mismatches() {
    let s = csv("n\n1\nN/A\n3\n");
    let det = detect(&s);
    assert_eq!(types(&det), [T::Text]);
    let mut commit = commit_of(&det);
    commit.columns[0].r#type = T::Number;
    let (content, warnings) = convert(&s, &commit).unwrap();
    assert_eq!(input(&content, 1, 0), "1");
    assert_eq!(input(&content, 2, 0), "N/A");
    let w = warnings
        .iter()
        .find(|w| w.code == W::ImportTypeMismatch)
        .expect("mismatch warning");
    assert_eq!((w.column, w.count), (Some(0), Some(1)));
}

#[test]
fn commit_picks_and_orders_columns_and_can_drop_the_header() {
    let s = csv("a,b,c\n1,x,3\n");
    let det = detect(&s);
    let mut commit = commit_of(&det);
    commit.columns = vec![
        ImportCommitColumn {
            index: 2,
            r#type: T::Number,
            name: "Third".into(),
        },
        ImportCommitColumn {
            index: 0,
            r#type: T::Number,
            name: "First".into(),
        },
    ];
    let (content, _) = convert(&s, &commit).unwrap();
    assert_eq!(input(&content, 0, 0), "Third");
    assert_eq!(input(&content, 0, 1), "First");
    assert_eq!(input(&content, 1, 0), "3");
    assert_eq!(input(&content, 1, 1), "1");
    assert_eq!(cell(&content, 0, 2), None);
    commit.header = false;
    let (content, _) = convert(&s, &commit).unwrap();
    assert_eq!(
        input(&content, 0, 0),
        "c",
        "row 1 is data now; a mismatch is kept as text"
    );
    // A column index outside the sheet is refused, not a panic.
    commit.columns[0].index = 99;
    assert!(convert(&s, &commit).is_err());
}

// ---------------------------------------------------------------- never panic

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = sniff(&bytes);
        let t = tmp(&bytes);
        if let Ok(s) = read_csv(&t.0, &CsvOpts::default(), &lim()) {
            let det = detect(&s);
            let _ = convert(&s, &commit_of(&det));
        }
        let _ = read_xlsx(&t.0, None, &lim());
    }

    #[test]
    fn corrupted_xlsx_never_panics(flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..16)) {
        let mut b = std::fs::read(fx("import_vi.xlsx")).unwrap();
        let n = b.len();
        for (i, v) in flips {
            b[i % n] = v;
        }
        let t = tmp(&b);
        if let Ok((_, s)) = read_xlsx(&t.0, None, &lim()) {
            let det = detect(&s);
            let _ = convert(&s, &commit_of(&det));
        }
    }

    #[test]
    fn random_text_csv_never_panics(text in "[a-z0-9,;\t|\"=+%./: \r\n-]{0,400}") {
        let t = tmp(text.as_bytes());
        if let Ok(s) = read_csv(&t.0, &CsvOpts::default(), &lim()) {
            let det = detect(&s);
            let _ = convert(&s, &commit_of(&det));
        }
    }
}

// ── G7b B0: the XLSX parts kept in memory are limited on the bytes really inflated ──
// Hostile files are built here from `merged.xlsx`, never committed.

const MIB: usize = 1024 * 1024;

/// `merged.xlsx` with `replace` swapped in for those entries and `extra` appended.
fn xlsx_with(replace: &[(&str, Vec<u8>)], extra: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let src = std::fs::read(fx("merged.xlsx")).unwrap();
    let mut zin = zip::ZipArchive::new(Cursor::new(src)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(1));
    for i in 0..zin.len() {
        let f = zin.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        match replace.iter().find(|(n, _)| *n == name) {
            Some((_, body)) => {
                drop(f);
                out.start_file(name.as_str(), opts).unwrap();
                out.write_all(body).unwrap();
            }
            None => out.raw_copy_file(f).unwrap(),
        }
    }
    for (name, body) in extra {
        out.start_file(*name, opts).unwrap();
        out.write_all(body).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn fixture_part(name: &str) -> Vec<u8> {
    let src = std::fs::read(fx("merged.xlsx")).unwrap();
    let mut zin = zip::ZipArchive::new(std::io::Cursor::new(src)).unwrap();
    let mut f = zin.by_name(name).unwrap();
    let mut v = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut v).unwrap();
    v
}

/// The fixture's own part, still valid XML, padded with spaces before `close` to `len` bytes.
fn padded(name: &str, close: &str, len: usize) -> Vec<u8> {
    let part = fixture_part(name);
    let at = part
        .windows(close.len())
        .rposition(|w| w == close.as_bytes())
        .unwrap_or_else(|| panic!("{name} ends with {close}"));
    assert!(len >= part.len());
    let mut v = part[..at].to_vec();
    v.resize(len - (part.len() - at), b' ');
    v.extend_from_slice(&part[at..]);
    assert_eq!(v.len(), len);
    v
}

fn styles(len: usize) -> Vec<u8> {
    padded("xl/styles.xml", "</styleSheet>", len)
}

fn refused(bytes: &[u8]) -> bool {
    let t = tmp(bytes);
    read_xlsx(&t.0, None, &lim()).err() == Some(ImportError::format())
}

fn reads(bytes: &[u8]) -> bool {
    let t = tmp(bytes);
    read_xlsx(&t.0, None, &lim()).is_ok()
}

/// Patch the declared uncompressed size of every header of entry `name` to `size`.
fn declare_size(b: &mut [u8], name: &str, size: u32) {
    let n = name.as_bytes();
    let mut hits = 0;
    for i in 46..=b.len() - n.len() {
        if &b[i..i + n.len()] != n {
            continue;
        }
        if b[i - 30..i - 26] == [0x50, 0x4b, 0x03, 0x04] {
            b[i - 30 + 22..i - 30 + 26].copy_from_slice(&size.to_le_bytes());
            hits += 1;
        }
        if b[i - 46..i - 42] == [0x50, 0x4b, 0x01, 0x02] {
            b[i - 46 + 24..i - 46 + 28].copy_from_slice(&size.to_le_bytes());
            hits += 1;
        }
    }
    assert_eq!(hits, 2, "local and central header of {name}");
}

#[test]
fn the_unchanged_rebuilt_fixture_is_read() {
    assert!(reads(&xlsx_with(&[], &[])));
}

#[test]
fn oversized_styles_part_is_refused_early() {
    // 64 MiB, valid XML: under the 1,000 MiB unpacked budget, over the 16 MiB part limit.
    assert!(refused(&xlsx_with(
        &[("xl/styles.xml", styles(64 * MIB))],
        &[]
    )));
}

#[test]
fn styles_part_at_the_limit_is_read() {
    assert!(reads(&xlsx_with(
        &[("xl/styles.xml", styles(16 * MIB))],
        &[]
    )));
    assert!(refused(&xlsx_with(
        &[("xl/styles.xml", styles(16 * MIB + 1))],
        &[]
    )));
}

#[test]
fn oversized_workbook_and_rels_parts_are_refused() {
    let wb = padded("xl/workbook.xml", "</workbook>", 4 * MIB + 1);
    assert!(refused(&xlsx_with(&[("xl/workbook.xml", wb)], &[])));
    let rels = padded(
        "xl/_rels/workbook.xml.rels",
        "</Relationships>",
        4 * MIB + 1,
    );
    assert!(refused(&xlsx_with(
        &[("xl/_rels/workbook.xml.rels", rels)],
        &[]
    )));
    let wb = padded("xl/workbook.xml", "</workbook>", 4 * MIB);
    let rels = padded("xl/_rels/workbook.xml.rels", "</Relationships>", 4 * MIB);
    assert!(reads(&xlsx_with(
        &[
            ("xl/workbook.xml", wb),
            ("xl/_rels/workbook.xml.rels", rels)
        ],
        &[]
    )));
}

#[test]
fn oversized_theme_part_is_refused() {
    // `merged.xlsx` has no theme: add one. Nothing parses it yet; B5 will.
    let theme = |n: usize| vec![b' '; n];
    let name = "xl/theme/theme1.xml";
    assert!(refused(&xlsx_with(&[], &[(name, theme(4 * MIB + 1))])));
    assert!(reads(&xlsx_with(&[], &[(name, theme(4 * MIB))])));
}

#[test]
fn other_parts_are_only_counted_against_the_budget() {
    // 32 MiB in a part nobody keeps is fine under the 1,000 MiB budget.
    let big = vec![b' '; 32 * MIB];
    assert!(reads(&xlsx_with(&[], &[("xl/media/big.bin", big)])));
}

#[test]
fn duplicate_styles_entry_is_refused() {
    // The writer will not write a duplicate name: write a look-alike and rename it in place.
    let mut b = xlsx_with(&[], &[("xl/styles.xmZ", styles(4096))]);
    let (from, to) = (b"xl/styles.xmZ", b"xl/styles.xml");
    let mut hits = 0;
    for i in 0..=b.len() - from.len() {
        if &b[i..i + from.len()] == from {
            b[i..i + to.len()].copy_from_slice(to);
            hits += 1;
        }
    }
    assert_eq!(hits, 2, "local and central header");
    assert!(refused(&b));
}

#[test]
fn duplicate_workbook_entry_is_refused() {
    let wb = fixture_part("xl/workbook.xml");
    let mut b = xlsx_with(&[], &[("xl/workbook.xmZ", wb)]);
    let (from, to) = (b"xl/workbook.xmZ", b"xl/workbook.xml");
    for i in 0..=b.len() - from.len() {
        if &b[i..i + from.len()] == from {
            b[i..i + to.len()].copy_from_slice(to);
        }
    }
    assert!(refused(&b));
}

#[test]
fn wrong_declared_size_is_not_trusted() {
    // 17 MiB of styles declared as 100 bytes: the real bytes are counted (the zip reader also
    // stops at the declared size, so this held before B0 too).
    let mut big = xlsx_with(&[("xl/styles.xml", styles(17 * MIB))], &[]);
    declare_size(&mut big, "xl/styles.xml", 100);
    assert!(refused(&big));
    // 4 KiB declared as 64 MiB: a declared size over the limit refuses nothing.
    let mut small = xlsx_with(&[("xl/styles.xml", styles(4096))], &[]);
    declare_size(&mut small, "xl/styles.xml", 64 << 20);
    assert!(reads(&small));
}

// ── sharedStrings.xml: calamine loads every shared string into memory, so the part is capped ──

/// Padded with empty strings: a run without a tag has a limit of its own.
fn shared_strings(len: usize) -> Vec<u8> {
    let part = fixture_part("xl/sharedStrings.xml");
    let at = part.len() - "</sst>".len();
    assert_eq!(&part[at..], b"</sst>");
    let tag = format!("<x>{}</x>", " ".repeat(1000)).into_bytes();
    let pad = len - part.len();
    let mut v = part[..at].to_vec();
    v.extend(tag.iter().cycle().take(pad / tag.len() * tag.len()));
    v.resize(len - "</sst>".len(), b' ');
    v.extend_from_slice(&part[at..]);
    assert_eq!(v.len(), len);
    v
}

#[test]
fn shared_strings_part_at_the_limit_is_read_and_one_byte_more_is_refused() {
    assert!(reads(&xlsx_with(
        &[("xl/sharedStrings.xml", shared_strings(128 * MIB))],
        &[]
    )));
    assert!(refused(&xlsx_with(
        &[("xl/sharedStrings.xml", shared_strings(128 * MIB + 1))],
        &[]
    )));
}

#[test]
fn shared_strings_declared_size_is_not_trusted() {
    // 129 MiB declared as 100 bytes: refused (the zip reader also stops at the declared size,
    // so the XML is cut and this held before the cap too; the cap counts real bytes anyway).
    let mut big = xlsx_with(&[("xl/sharedStrings.xml", shared_strings(129 * MIB))], &[]);
    declare_size(&mut big, "xl/sharedStrings.xml", 100);
    assert!(refused(&big));
    // 4 KiB declared as 200 MiB: a declared size over the limit refuses nothing.
    let mut small = xlsx_with(&[("xl/sharedStrings.xml", shared_strings(4096))], &[]);
    declare_size(&mut small, "xl/sharedStrings.xml", 200 << 20);
    assert!(reads(&small));
}

// The same part under another spelling is the same part to calamine, so it is held to the same
// cap (QA S2-A): case and `\` for `/` change nothing.
fn rename_in_place(b: &mut [u8], from: &str, to: &str) -> usize {
    assert_eq!(from.len(), to.len());
    let (f, t) = (from.as_bytes(), to.as_bytes());
    let mut hits = 0;
    for i in 0..=b.len() - f.len() {
        if &b[i..i + f.len()] == f {
            b[i..i + t.len()].copy_from_slice(t);
            hits += 1;
        }
    }
    hits
}

#[test]
fn a_case_variant_styles_part_is_held_to_the_limit() {
    let mut b = xlsx_with(&[("xl/styles.xml", styles(64 * MIB))], &[]);
    assert_eq!(rename_in_place(&mut b, "xl/styles.xml", "XL/STYLES.XML"), 2);
    assert!(refused(&b) && !reads(&b));
}

#[test]
fn a_backslash_styles_part_is_held_to_the_limit() {
    let mut b = xlsx_with(&[("xl/styles.xml", styles(64 * MIB))], &[]);
    assert_eq!(
        rename_in_place(&mut b, "xl/styles.xml", "xl\\styles.xml"),
        2
    );
    assert!(refused(&b) && !reads(&b));
}

#[test]
fn an_exact_part_plus_a_case_variant_of_it_is_refused() {
    let mut b = xlsx_with(&[], &[("xl/styles.xmZ", styles(64 * MIB))]);
    assert_eq!(rename_in_place(&mut b, "xl/styles.xmZ", "XL/STYLES.XML"), 2);
    assert!(refused(&b) && !reads(&b));
}

#[test]
fn an_exact_workbook_plus_a_case_variant_workbook_is_refused() {
    let wb = padded("xl/workbook.xml", "</workbook>", 64 * MIB);
    let mut b = xlsx_with(&[], &[("xl/workbook.xmZ", wb)]);
    assert_eq!(
        rename_in_place(&mut b, "xl/workbook.xmZ", "XL/WORKBOOK.XML"),
        2
    );
    assert!(refused(&b) && !reads(&b));
}

/// QA probes (S3): parts calamine reads that the guard must cap, with the workbook folder moved
/// by `_rels/.rels`.
mod relocated_workbook {
    use super::*;
    use std::io::{Cursor, Write};

    const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RNS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn build(dir: &str, styles_pad: usize, with_xl_dummy: bool) -> Tmp {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        let mut put = |name: &str, body: &[u8]| {
            w.start_file(name, o).unwrap();
            w.write_all(body).unwrap();
        };
        put("[Content_Types].xml", b"<Types/>");
        put("_rels/.rels", format!(r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RNS}/officeDocument" Target="/{dir}/workbook.xml"/></Relationships>"#).as_bytes());
        put(&format!("{dir}/workbook.xml"), format!(r#"<workbook xmlns="{NS}" xmlns:r="{RNS}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#).as_bytes());
        put(&format!("{dir}/_rels/workbook.xml.rels"), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RNS}/worksheet" Target="worksheets/s.xml"/></Relationships>"#).as_bytes());
        put(&format!("{dir}/worksheets/s.xml"), format!(r#"<worksheet xmlns="{NS}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>hello</t></is></c><c r="B1" s="1"><v>0.25</v></c></row></sheetData></worksheet>"#).as_bytes());
        w.start_file(format!("{dir}/styles.xml"), o).unwrap();
        w.write_all(format!(r#"<styleSheet xmlns="{NS}"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="9"/></cellXfs>"#).as_bytes()).unwrap();
        let chunk = vec![b' '; 1 << 20];
        let mut left = styles_pad;
        while left > 0 {
            let n = left.min(chunk.len());
            w.write_all(&chunk[..n]).unwrap();
            left -= n;
        }
        w.write_all(b"</styleSheet>").unwrap();
        if with_xl_dummy {
            w.start_file("xl/workbook.xml", o).unwrap();
            w.write_all(b"<x/>").unwrap();
        }
        tmp(&w.finish().unwrap().into_inner())
    }

    #[test]
    fn control_styles_over_cap_under_xl_is_refused() {
        let t = build("xl", 17 << 20, false);
        assert!(
            read_xlsx(&t.0, None, &lim()).is_err(),
            "styles of 17 MiB under xl/ must be refused"
        );
    }

    #[test]
    fn styles_over_cap_in_a_relocated_workbook_dir_is_refused_too() {
        let t = build("zz", 17 << 20, true);
        let r = read_xlsx(&t.0, None, &lim());
        assert!(
            r.is_err(),
            "calamine loads zz/styles.xml (17 MiB) into memory; the guard let it through: {:?}",
            r.map(|(_, s)| s.rows.len())
        );
    }

    /// The folder is followed, not refused: a workbook outside `xl/` imports, percent format included.
    #[test]
    fn a_relocated_workbook_reads_its_cells_and_percent_formats() {
        let t = build("zz", 0, true);
        let (_, sheet) = read_xlsx(&t.0, None, &lim()).unwrap();
        assert_eq!(sheet.rows[0][0], RawCell::Text("hello".into()));
        assert!(
            matches!(&sheet.rows[0][1], RawCell::Number(v, Some(code)) if *v == 0.25 && code.contains('%')),
            "{:?}",
            sheet.rows[0][1]
        );
    }
}
