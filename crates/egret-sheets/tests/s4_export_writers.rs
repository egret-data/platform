//! S4 B8: the CSV and XLSX export writers (spec §6.1, §7.3, S4-12..S4-14; plan §B8).
//!
//! CSV is read back as bytes and with the `csv` crate; XLSX with `calamine` (B5's reader) and,
//! for the styles, straight from the zip.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use calamine::{open_workbook, Data, Reader, Xlsx};
use chrono::NaiveDate;
use egret_query_api::port::RowStream;
use egret_sheets::dto::{ColumnFormat, ColumnType};
use egret_sheets::export::{
    csv_writer, safe_file_name, write_stream, xlsx_num_format, xlsx_writer, ExportColumn,
    ExportWarning, ExportWarningCode, WriteError, MAX_COLUMNS, XLSX_MAX_DATA_ROWS,
};
use serde_json::{json, Value};

// ── helpers ─────────────────────────────────────────────────────────────────

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("egret-s4-b8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn col(label: &str, ty: ColumnType) -> ExportColumn {
    ExportColumn {
        label: label.into(),
        ty,
        format: None,
    }
}

fn fcol(label: &str, ty: ColumnType, format: ColumnFormat) -> ExportColumn {
    ExportColumn {
        label: label.into(),
        ty,
        format: Some(format),
    }
}

/// A JSON number with its exact text (the workspace builds serde_json with
/// `arbitrary_precision`, as engine rows arrive).
fn num(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// Write `cols` and `rows` as CSV; the file's bytes, the writer's byte count and warnings.
fn csv_bytes(cols: &[ExportColumn], rows: &[Vec<Value>]) -> (Vec<u8>, u64, Vec<ExportWarning>) {
    let dir = Dir::new();
    let path = dir.path("out.csv");
    let mut w = csv_writer(File::create(&path).unwrap());
    w.header(cols).unwrap();
    w.rows(rows).unwrap();
    let warnings = w.warnings();
    let n = w.finish().unwrap();
    (std::fs::read(&path).unwrap(), n, warnings)
}

/// The CSV records after the BOM, parsed back with the `csv` crate.
fn csv_records(bytes: &[u8]) -> Vec<Vec<String>> {
    assert_eq!(&bytes[..3], b"\xEF\xBB\xBF", "BOM");
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(&bytes[3..])
        .records()
        .map(|r| r.unwrap().iter().map(String::from).collect())
        .collect()
}

fn write_xlsx(
    path: &Path,
    sheet: &str,
    cols: &[ExportColumn],
    rows: &[Vec<Value>],
) -> (u64, Vec<ExportWarning>) {
    let mut w = xlsx_writer(path, sheet).unwrap();
    w.header(cols).unwrap();
    w.rows(rows).unwrap();
    let warnings = w.warnings();
    (w.finish().unwrap(), warnings)
}

/// Every cell of the first sheet, by row.
fn xlsx_cells(path: &Path) -> (String, Vec<Vec<Data>>) {
    let mut wb: Xlsx<_> = open_workbook(path).unwrap();
    let name = wb.sheet_names()[0].clone();
    let range = wb.worksheet_range(&name).unwrap();
    (name, range.rows().map(|r| r.to_vec()).collect())
}

/// One part of the XLSX zip, as text.
fn xlsx_part(path: &Path, part: &str) -> String {
    let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    zip.by_name(part).unwrap().read_to_string(&mut s).unwrap();
    s
}

/// Excel's serial day for `d` (1900 system; after 1900-03-01).
fn serial(d: NaiveDate) -> f64 {
    (d - NaiveDate::from_ymd_opt(1899, 12, 30).unwrap()).num_days() as f64
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

// ── CSV ─────────────────────────────────────────────────────────────────────

#[test]
fn csv_starts_with_a_utf8_bom_uses_commas_and_crlf() {
    let (bytes, n, _) = csv_bytes(
        &[col("Region", ColumnType::S), col("Revenue", ColumnType::N)],
        &[
            vec![json!("North"), num("10")],
            vec![json!("South"), num("20")],
        ],
    );
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
    assert_eq!(
        String::from_utf8(bytes[3..].to_vec()).unwrap(),
        "Region,Revenue\r\nNorth,10\r\nSouth,20\r\n"
    );
    assert_eq!(n, bytes.len() as u64, "finish returns the file size");
}

#[test]
fn csv_text_starting_with_a_formula_character_gets_a_quote_prefix() {
    let values = [
        "=SUM(A1)", "+1", "-x", "@a", "\tz", "\rq", "ok", "a=b", "'x", "",
    ];
    let rows: Vec<Vec<Value>> = values.iter().map(|v| vec![json!(v)]).collect();
    let (bytes, _, _) = csv_bytes(&[col("=cmd", ColumnType::S)], &rows);
    let recs = csv_records(&bytes);
    let got: Vec<&str> = recs.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(
        got,
        vec![
            "'=cmd",
            "'=SUM(A1)",
            "'+1",
            "'-x",
            "'@a",
            "'\tz",
            "'\rq",
            "ok",
            "a=b",
            "'x",
            ""
        ]
    );
    // The CR cell is quoted on disk, so no reader splits it.
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    assert!(text.contains("\"'\rq\""), "{text:?}");
}

#[test]
fn csv_numbers_are_never_prefixed_and_keep_their_exact_text() {
    let (bytes, _, _) = csv_bytes(
        &[col("n", ColumnType::N)],
        &[
            vec![num("-5")],
            vec![json!("-5")],
            vec![num("-0.5")],
            vec![json!("+5")],
            vec![num("12345678901234567890.12")],
            vec![json!("12345678901234567890.12")],
            vec![num("1e5")],
            vec![num("0.1")],
        ],
    );
    let recs = csv_records(&bytes);
    let got: Vec<&str> = recs[1..].iter().map(|r| r[0].as_str()).collect();
    assert_eq!(
        got,
        vec![
            "-5",
            "-5",
            "-0.5",
            "5",
            "12345678901234567890.12",
            "12345678901234567890.12",
            // serde_json's `arbitrary_precision` keeps the digits and spells the exponent `e+5`.
            "1e+5",
            "0.1"
        ]
    );
}

#[test]
fn csv_text_that_looks_like_a_number_in_a_text_column_is_still_guarded() {
    let (bytes, _, _) = csv_bytes(
        &[col("s", ColumnType::S)],
        &[vec![json!("-5")], vec![num("-5")]],
    );
    let recs = csv_records(&bytes);
    assert_eq!(recs[1][0], "'-5");
    assert_eq!(recs[2][0], "'-5");
}

#[test]
fn csv_dates_booleans_nulls_and_calc_errors_are_raw_values() {
    let (bytes, _, warnings) = csv_bytes(
        &[
            col("d", ColumnType::D),
            col("ts", ColumnType::Ts),
            col("b", ColumnType::B),
            col("n", ColumnType::N),
            col("s", ColumnType::S),
        ],
        &[
            vec![
                json!("2024-02-29"),
                json!("2024-02-29 13:45:10.123"),
                json!(true),
                json!("#DIV/0!"),
                Value::Null,
            ],
            vec![
                Value::Null,
                Value::Null,
                json!(false),
                Value::Null,
                json!({ "a": 1 }),
            ],
        ],
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    assert_eq!(
        text,
        "d,ts,b,n,s\r\n2024-02-29,2024-02-29 13:45:10.123,true,#DIV/0!,\r\n,,false,,\"{\"\"a\"\":1}\"\r\n"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn csv_quotes_commas_quotes_and_newlines_per_rfc_4180() {
    let (bytes, _, _) = csv_bytes(
        &[col("s", ColumnType::S)],
        &[
            vec![json!("a,b")],
            vec![json!("say \"hi\"")],
            vec![json!("line1\nline2")],
            vec![json!("plain")],
        ],
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    assert_eq!(
        text,
        "s\r\n\"a,b\"\r\n\"say \"\"hi\"\"\"\r\n\"line1\nline2\"\r\nplain\r\n"
    );
}

#[test]
fn csv_vietnamese_text_round_trips_byte_exact_in_nfc_and_nfd() {
    let nfc = "Nguyễn Văn Ả, Hà Nội";
    let nfd = "Nguye\u{302}\u{303}n Va\u{306}n A\u{309}";
    let (bytes, _, _) = csv_bytes(
        &[col("Tên", ColumnType::S)],
        &[vec![json!(nfc)], vec![json!(nfd)]],
    );
    let recs = csv_records(&bytes);
    assert_eq!(recs[0][0], "Tên");
    assert_eq!(recs[1][0].as_bytes(), nfc.as_bytes());
    assert_eq!(recs[2][0].as_bytes(), nfd.as_bytes());
}

#[test]
fn csv_zero_rows_is_the_header_only() {
    let (bytes, n, _) = csv_bytes(&[col("a", ColumnType::S), col("b", ColumnType::N)], &[]);
    assert_eq!(bytes, b"\xEF\xBB\xBFa,b\r\n");
    assert_eq!(n, 8);
}

#[test]
fn csv_nan_and_infinity_are_empty_and_counted() {
    let (bytes, _, warnings) = csv_bytes(
        &[col("n", ColumnType::N)],
        &[
            vec![json!("NaN")],
            vec![json!("Infinity")],
            vec![json!("-Infinity")],
            vec![num("1")],
        ],
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    // The csv crate writes a lone empty field as `""` so the line is not blank.
    assert_eq!(text, "n\r\n\"\"\r\n\"\"\r\n\"\"\r\n1\r\n");
    assert_eq!(
        warnings,
        vec![ExportWarning {
            code: ExportWarningCode::NotANumber,
            count: 3
        }]
    );
    assert_eq!(
        warnings[0].message(),
        "3 values were not a number (NaN or infinity) and were left empty."
    );
}

#[test]
fn csv_short_rows_are_padded_and_wide_rows_refused() {
    let dir = Dir::new();
    let mut w = csv_writer(File::create(dir.path("a.csv")).unwrap());
    w.header(&[col("a", ColumnType::S), col("b", ColumnType::S)])
        .unwrap();
    w.rows(&[vec![json!("x")]]).unwrap();
    let err = w
        .rows(&[vec![json!("x"), json!("y"), json!("z")]])
        .unwrap_err();
    assert!(
        matches!(
            err,
            WriteError::RowTooWide {
                cells: 3,
                columns: 2,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(w.rows_written(), 1);
    w.finish().unwrap();
    assert_eq!(
        std::fs::read(dir.path("a.csv")).unwrap(),
        b"\xEF\xBB\xBFa,b\r\nx,\r\n"
    );
}

#[test]
fn csv_rows_before_the_header_are_refused() {
    let dir = Dir::new();
    let mut w = csv_writer(File::create(dir.path("a.csv")).unwrap());
    let err = w.rows(&[vec![json!("x")]]).unwrap_err();
    assert!(matches!(err, WriteError::OutOfOrder(_)), "{err:?}");
}

#[test]
fn both_writers_take_16384_columns_and_refuse_16385() {
    let dir = Dir::new();
    let ok: Vec<ExportColumn> = (0..MAX_COLUMNS)
        .map(|i| col(&format!("c{i}"), ColumnType::N))
        .collect();
    let mut too_many = ok.clone();
    too_many.push(col("extra", ColumnType::N));
    let row: Vec<Value> = (0..MAX_COLUMNS).map(|i| json!(i)).collect();

    let mut w = csv_writer(File::create(dir.path("ok.csv")).unwrap());
    w.header(&ok).unwrap();
    w.rows(std::slice::from_ref(&row)).unwrap();
    w.finish().unwrap();
    let mut w = csv_writer(File::create(dir.path("bad.csv")).unwrap());
    let err = w.header(&too_many).unwrap_err();
    assert!(
        matches!(
            err,
            WriteError::TooManyColumns {
                columns: 16_385,
                limit: 16_384
            }
        ),
        "{err:?}"
    );

    let mut w = xlsx_writer(&dir.path("ok.xlsx"), "S").unwrap();
    w.header(&ok).unwrap();
    w.rows(std::slice::from_ref(&row)).unwrap();
    w.finish().unwrap();
    let (_, cells) = xlsx_cells(&dir.path("ok.xlsx"));
    assert_eq!(cells[0].len(), 16_384);
    assert_eq!(cells[1][16_383], Data::Float(16_383.0));
    let mut w = xlsx_writer(&dir.path("bad.xlsx"), "S").unwrap();
    let err = w.header(&too_many).unwrap_err();
    assert!(
        matches!(
            err,
            WriteError::TooManyColumns {
                columns: 16_385,
                ..
            }
        ),
        "{err:?}"
    );
}

// ── XLSX ────────────────────────────────────────────────────────────────────

#[test]
fn xlsx_cells_are_typed_and_text_is_never_a_formula() {
    let dir = Dir::new();
    let path = dir.path("t.xlsx");
    let cols = [
        col("n", ColumnType::N),
        col("d", ColumnType::D),
        col("ts", ColumnType::Ts),
        col("b", ColumnType::B),
        col("s", ColumnType::S),
    ];
    let rows = vec![
        vec![
            num("42"),
            json!("2024-02-29"),
            json!("2024-02-29 13:45:10"),
            json!(true),
            json!("=1+1"),
        ],
        vec![
            num("12345678901234567890"),
            json!("not a date"),
            json!("2024-02-29 13:45:10 UTC"),
            json!(false),
            json!("Nguyễn Văn Ả"),
        ],
        vec![
            json!("#DIV/0!"),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ],
        vec![
            num("-0.5"),
            json!("1899-12-31"),
            json!("2024-01-01T00:00:00.5"),
            json!("true"),
            num("7"),
        ],
        vec![
            json!("1234.5678"),
            Value::Null,
            Value::Null,
            Value::Null,
            json!("@SUM(1)"),
        ],
    ];
    let (bytes, warnings) = write_xlsx(&path, "Sales", &cols, &rows);
    assert_eq!(bytes, std::fs::metadata(&path).unwrap().len());
    assert!(warnings.is_empty(), "{warnings:?}");
    let (name, c) = xlsx_cells(&path);
    assert_eq!(name, "Sales");
    assert_eq!(
        c[0],
        vec![
            Data::String("n".into()),
            Data::String("d".into()),
            Data::String("ts".into()),
            Data::String("b".into()),
            Data::String("s".into()),
        ]
    );
    assert_eq!(c[1][0], Data::Float(42.0));
    match &c[1][1] {
        Data::DateTime(dt) => {
            assert!(dt.is_datetime());
            assert_eq!(dt.as_f64(), serial(date(2024, 2, 29)));
        }
        other => panic!("date cell: {other:?}"),
    }
    match &c[1][2] {
        Data::DateTime(dt) => {
            let want = serial(date(2024, 2, 29)) + (13.0 * 3600.0 + 45.0 * 60.0 + 10.0) / 86_400.0;
            assert!((dt.as_f64() - want).abs() < 1e-9, "{}", dt.as_f64());
        }
        other => panic!("timestamp cell: {other:?}"),
    }
    assert_eq!(c[1][3], Data::Bool(true));
    assert_eq!(c[1][4], Data::String("=1+1".into()));
    // 20 digits: a string cell, exact.
    assert_eq!(c[2][0], Data::String("12345678901234567890".into()));
    // A value that is not the column's type stays text rather than being dropped.
    assert_eq!(c[2][1], Data::String("not a date".into()));
    assert_eq!(c[2][2], Data::String("2024-02-29 13:45:10 UTC".into()));
    assert_eq!(c[2][3], Data::Bool(false));
    assert_eq!(c[2][4], Data::String("Nguyễn Văn Ả".into()));
    assert_eq!(c[3][0], Data::String("#DIV/0!".into()));
    assert_eq!(c[3][1], Data::Empty);
    assert_eq!(c[4][0], Data::Float(-0.5));
    // Before 1900 Excel has no date: the ISO text, not a wrong serial.
    assert_eq!(c[4][1], Data::String("1899-12-31".into()));
    assert!(matches!(c[4][2], Data::DateTime(_)), "{:?}", c[4][2]);
    assert_eq!(c[4][3], Data::Bool(true));
    assert_eq!(c[4][4], Data::String("7".into()));
    assert_eq!(c[5][0], Data::Float(1234.5678));
    assert_eq!(c[5][4], Data::String("@SUM(1)".into()));

    let sheet = xlsx_part(&path, "xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("<f>") && !sheet.contains("<f "), "{sheet}");
}

#[test]
fn xlsx_decimal_precision_boundary_is_15_significant_digits() {
    let dir = Dir::new();
    let path = dir.path("p.xlsx");
    let rows = vec![
        vec![num("123456789012345")],          // 15 digits: number
        vec![num("1234567890123456")],         // 16: text
        vec![json!("0.000123456789012345")],   // 15 significant: number
        vec![json!("1.50000000000000000000")], // trailing zeros are not significant
        vec![json!("-12345678901234567890.12")],
    ];
    write_xlsx(&path, "S", &[col("n", ColumnType::N)], &rows);
    let (_, c) = xlsx_cells(&path);
    assert_eq!(c[1][0], Data::Float(123456789012345.0));
    assert_eq!(c[2][0], Data::String("1234567890123456".into()));
    assert_eq!(c[3][0], Data::Float(0.000123456789012345));
    assert_eq!(c[4][0], Data::Float(1.5));
    assert_eq!(c[5][0], Data::String("-12345678901234567890.12".into()));
}

#[test]
fn xlsx_number_formats_follow_the_spec_table() {
    use ColumnFormat::*;
    let cases: Vec<(ColumnFormat, Option<&str>)> = vec![
        (General, None),
        (
            Number {
                decimals: 0,
                thousands: true,
            },
            Some("#,##0"),
        ),
        (
            Number {
                decimals: 2,
                thousands: true,
            },
            Some("#,##0.00"),
        ),
        (
            Number {
                decimals: 3,
                thousands: false,
            },
            Some("0.000"),
        ),
        (Percent { decimals: 0 }, Some("0%")),
        (Percent { decimals: 1 }, Some("0.0%")),
        (
            Currency {
                code: "VND".into(),
                decimals: 0,
            },
            Some("#,##0 \"₫\""),
        ),
        (
            Currency {
                code: "USD".into(),
                decimals: 2,
            },
            Some("\"$\"#,##0.00"),
        ),
        (
            Currency {
                code: "EUR".into(),
                decimals: 2,
            },
            Some("#,##0.00 \"EUR\""),
        ),
        // A code is letters only: nothing can break out of the quotes.
        (
            Currency {
                code: "X\"Y;\\".into(),
                decimals: 0,
            },
            Some("#,##0 \"XY\""),
        ),
        (
            Date {
                pattern: "DD/MM/YYYY".into(),
            },
            Some("yyyy-mm-dd"),
        ),
        (Text, Some("@")),
        // Excel keeps at most 30 decimals.
        (
            Number {
                decimals: 99,
                thousands: false,
            },
            Some("0.000000000000000000000000000000"),
        ),
    ];
    for (f, want) in cases {
        assert_eq!(xlsx_num_format(&f).as_deref(), want, "{f:?}");
    }
}

#[test]
fn xlsx_cells_carry_their_column_format_and_dates_their_date_format() {
    let dir = Dir::new();
    let path = dir.path("f.xlsx");
    let cols = [
        fcol(
            "amount",
            ColumnType::N,
            ColumnFormat::Number {
                decimals: 2,
                thousands: true,
            },
        ),
        fcol(
            "share",
            ColumnType::N,
            ColumnFormat::Percent { decimals: 1 },
        ),
        col("day", ColumnType::D),
        col("at", ColumnType::Ts),
        fcol(
            "at_day",
            ColumnType::Ts,
            ColumnFormat::Date {
                pattern: "DD/MM/YYYY".into(),
            },
        ),
    ];
    let rows = vec![vec![
        num("1234.5"),
        num("0.125"),
        json!("2024-02-28"),
        json!("2024-02-28 08:00:00"),
        json!("2024-02-28 08:00:00"),
    ]];
    write_xlsx(&path, "S", &cols, &rows);
    let styles = xlsx_part(&path, "xl/styles.xml");
    for code in ["#,##0.00", "0.0%", "yyyy-mm-dd", "yyyy-mm-dd hh:mm:ss"] {
        assert!(
            styles.contains(&format!("formatCode=\"{code}\"")),
            "{code}: {styles}"
        );
    }
    let (_, c) = xlsx_cells(&path);
    assert_eq!(c[1][0], Data::Float(1234.5));
    assert_eq!(c[1][1], Data::Float(0.125));
    for (i, cell) in c[1].iter().enumerate().take(5).skip(2) {
        assert!(matches!(cell, Data::DateTime(_)), "{i}: {cell:?}");
    }
}

#[test]
fn xlsx_long_text_is_cut_to_32767_utf16_units_and_counted() {
    let dir = Dir::new();
    let path = dir.path("l.xlsx");
    let long = "a".repeat(40_000);
    let emoji = "😀".repeat(20_000); // 40,000 UTF-16 units
    let exact = "b".repeat(32_767);
    let (_, warnings) = write_xlsx(
        &path,
        "S",
        &[col("s", ColumnType::S)],
        &[vec![json!(long)], vec![json!(emoji)], vec![json!(exact)]],
    );
    assert_eq!(
        warnings,
        vec![ExportWarning {
            code: ExportWarningCode::TextTruncated,
            count: 2
        }]
    );
    assert_eq!(
        warnings[0].message(),
        "2 text cells were longer than 32,767 characters and were cut to fit Excel."
    );
    let (_, c) = xlsx_cells(&path);
    assert_eq!(c[1][0], Data::String("a".repeat(32_767)));
    // Never half a surrogate pair: 16,383 emoji = 32,766 units.
    assert_eq!(c[2][0], Data::String("😀".repeat(16_383)));
    assert_eq!(c[3][0], Data::String("b".repeat(32_767)));
}

#[test]
fn xlsx_nan_is_an_empty_cell_and_counted() {
    let dir = Dir::new();
    let path = dir.path("n.xlsx");
    let (_, warnings) = write_xlsx(
        &path,
        "S",
        &[col("n", ColumnType::N), col("m", ColumnType::N)],
        &[
            vec![json!("NaN"), num("1")],
            vec![json!("Infinity"), num("2")],
        ],
    );
    assert_eq!(
        warnings,
        vec![ExportWarning {
            code: ExportWarningCode::NotANumber,
            count: 2
        }]
    );
    let (_, c) = xlsx_cells(&path);
    assert_eq!(c[1][0], Data::Empty);
    assert_eq!(c[2][0], Data::Empty);
    assert_eq!(c[2][1], Data::Float(2.0));
}

#[test]
fn xlsx_zero_rows_is_the_header_only() {
    let dir = Dir::new();
    let path = dir.path("z.xlsx");
    write_xlsx(
        &path,
        "S",
        &[col("a", ColumnType::S), col("b", ColumnType::N)],
        &[],
    );
    let (_, c) = xlsx_cells(&path);
    assert_eq!(
        c,
        vec![vec![Data::String("a".into()), Data::String("b".into())]]
    );
}

#[test]
fn xlsx_sheet_name_is_made_valid_for_excel() {
    let dir = Dir::new();
    for (asked, want) in [
        ("Q1/Q2: sales*[x]?", "Q1_Q2_ sales__x__"),
        ("'quoted'", "quoted"),
        ("", "Sheet1"),
        (
            "Doanh thu theo khu vực và tháng năm 2026",
            "Doanh thu theo khu vực và tháng",
        ),
    ] {
        let path = dir.path("s.xlsx");
        write_xlsx(&path, asked, &[col("a", ColumnType::S)], &[]);
        let (name, _) = xlsx_cells(&path);
        assert_eq!(name, want, "{asked:?}");
        assert!(name.chars().count() <= 31);
    }
}

#[test]
fn xlsx_rows_before_the_header_and_wide_rows_are_refused() {
    let dir = Dir::new();
    let mut w = xlsx_writer(&dir.path("o.xlsx"), "S").unwrap();
    assert!(matches!(
        w.rows(&[vec![json!(1)]]).unwrap_err(),
        WriteError::OutOfOrder(_)
    ));
    w.header(&[col("a", ColumnType::N)]).unwrap();
    assert!(matches!(
        w.header(&[col("a", ColumnType::N)]).unwrap_err(),
        WriteError::OutOfOrder(_)
    ));
    assert!(matches!(
        w.rows(&[vec![json!(1), json!(2)]]).unwrap_err(),
        WriteError::RowTooWide { row: 1, .. }
    ));
}

/// VmHWM (peak resident set) of this process, in KiB. nextest runs each test in its own
/// process, so the peak is this test's.
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn xlsx_takes_1048575_data_rows_and_refuses_the_next_in_constant_memory() {
    let dir = Dir::new();
    let path = dir.path("big.xlsx");
    let mut w = xlsx_writer(&path, "Big").unwrap();
    w.header(&[col("id", ColumnType::N), col("label", ColumnType::S)])
        .unwrap();
    let before = peak_kib();
    let batch = 10_000u64;
    let mut next = 0u64;
    while next < XLSX_MAX_DATA_ROWS {
        let n = batch.min(XLSX_MAX_DATA_ROWS - next);
        let rows: Vec<Vec<Value>> = (next..next + n)
            .map(|i| vec![json!(i), json!(format!("row {i}"))])
            .collect();
        w.rows(&rows).unwrap();
        next += n;
    }
    assert_eq!(w.rows_written(), XLSX_MAX_DATA_ROWS);
    // Row 1,048,577 of the sheet (the header is row 1) does not fit.
    let err = w.rows(&[vec![json!(0), json!("x")]]).unwrap_err();
    assert!(
        matches!(err, WriteError::TooManyRows { limit: 1_048_575 }),
        "{err:?}"
    );
    assert_eq!(w.rows_written(), XLSX_MAX_DATA_ROWS);
    let bytes = w.finish().unwrap();
    let growth_mib = (peak_kib() - before) / 1024;
    eprintln!("xlsx 1,048,575 rows: {bytes} bytes, peak RSS growth {growth_mib} MiB");
    assert!(growth_mib < 100, "peak RSS grew {growth_mib} MiB");
    let sheet_tail = {
        let mut zip = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut f = zip.by_name("xl/worksheets/sheet1.xml").unwrap();
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        String::from_utf8_lossy(&buf[buf.len().saturating_sub(400)..]).into_owned()
    };
    assert!(sheet_tail.contains("r=\"1048576\""), "{sheet_tail}");
    // The constant-memory temp file lives beside the output and is gone after finish.
    let left: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, vec![std::ffi::OsString::from("big.xlsx")]);
}

// ── write_stream ────────────────────────────────────────────────────────────

fn stream(batches: Vec<Result<Vec<Vec<Value>>, egret_core::Error>>) -> RowStream {
    Box::pin(futures_util::stream::iter(batches))
}

fn batch(from: u64, n: u64) -> Vec<Vec<Value>> {
    (from..from + n).map(|i| vec![json!(i)]).collect()
}

#[tokio::test]
async fn write_stream_stops_at_the_cap_and_says_truncated_only_when_more_rows_came() {
    let dir = Dir::new();
    // Three batches of 2, cap 5: 5 rows, truncated.
    let path = dir.path("a.csv");
    let mut w = csv_writer(File::create(&path).unwrap());
    w.header(&[col("n", ColumnType::N)]).unwrap();
    let mut s = stream(vec![Ok(batch(0, 2)), Ok(batch(2, 2)), Ok(batch(4, 2))]);
    let d = write_stream(w.as_mut(), &mut s, 5).await.unwrap();
    assert_eq!((d.rows, d.truncated), (5, true));
    assert_eq!(w.rows_written(), 5);
    w.finish().unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "\u{feff}n\r\n0\r\n1\r\n2\r\n3\r\n4\r\n"
    );
    // Exactly the cap, then the end (an empty batch between): not truncated.
    let mut w = csv_writer(File::create(dir.path("b.csv")).unwrap());
    w.header(&[col("n", ColumnType::N)]).unwrap();
    let mut s = stream(vec![Ok(batch(0, 3)), Ok(Vec::new()), Ok(batch(3, 3))]);
    let d = write_stream(w.as_mut(), &mut s, 6).await.unwrap();
    assert_eq!((d.rows, d.truncated), (6, false));
    // Cap reached at a batch edge and one more row arrives: truncated.
    let mut w = csv_writer(File::create(dir.path("c.csv")).unwrap());
    w.header(&[col("n", ColumnType::N)]).unwrap();
    let mut s = stream(vec![Ok(batch(0, 3)), Ok(batch(3, 1))]);
    let d = write_stream(w.as_mut(), &mut s, 3).await.unwrap();
    assert_eq!((d.rows, d.truncated), (3, true));
}

#[tokio::test]
async fn write_stream_reports_a_stream_error() {
    let dir = Dir::new();
    let mut w = xlsx_writer(&dir.path("e.xlsx"), "S").unwrap();
    w.header(&[col("n", ColumnType::N)]).unwrap();
    let mut s = stream(vec![Ok(batch(0, 2)), Err(egret_core::Error::Forbidden)]);
    let err = write_stream(w.as_mut(), &mut s, 100).await.unwrap_err();
    assert!(matches!(err, WriteError::Source(_)), "{err:?}");
    assert_eq!(w.rows_written(), 2);
}

// ── file names ──────────────────────────────────────────────────────────────

#[test]
fn safe_file_name_replaces_reserved_characters() {
    assert_eq!(
        safe_file_name("Q1/Q2: sales*", "Tab|1", "csv"),
        "Q1_Q2_ sales_ - Tab_1.csv"
    );
    assert_eq!(
        safe_file_name("a\\b\"c<d>e?", "x\u{0}y\u{7f}z\n", "xlsx"),
        "a_b_c_d_e_ - x_y_z_.xlsx"
    );
}

#[test]
fn safe_file_name_cuts_to_120_characters_on_a_char_boundary() {
    let wb = "Báo cáo doanh thu theo tỉnh thành ".repeat(10); // > 300 chars
    let name = safe_file_name(&wb, "Tổng hợp", "csv");
    let n = name.chars().count();
    assert!((115..=120).contains(&n), "{n}: {name}");
    assert!(name.ends_with(".csv"), "{name}");
    let stem = name.strip_suffix(".csv").unwrap();
    assert!(wb.starts_with(stem.trim_end()), "{name}");
    // NFD text: cut between scalar values, the result is still valid UTF-8 (a String).
    let nfd = "Nguye\u{302}\u{303}n ".repeat(40);
    let name = safe_file_name(&nfd, "T", "xlsx");
    assert!(name.chars().count() <= 120, "{name}");
    assert!(name.ends_with(".xlsx"));
}

#[test]
fn safe_file_name_never_ends_the_stem_in_a_dot_or_space_and_is_never_empty() {
    assert_eq!(safe_file_name("", "", "csv"), "export.csv");
    assert_eq!(safe_file_name("Sales.", "Q1 ", "csv"), "Sales. - Q1.csv");
}

#[test]
fn safe_file_name_drops_line_separators_zero_width_characters_and_the_bom() {
    // QA S4 on B9: U+2028/2029 break a header line, U+200B–U+200D and U+FEFF hide characters.
    assert_eq!(
        safe_file_name(
            "Sa\u{2028}les\u{2029}",
            "\u{200B}Q\u{200C}1\u{200D}\u{FEFF}",
            "c\u{FEFF}sv"
        ),
        "Sales - Q1.csv"
    );
    // A name of nothing but these is empty: the stem falls back.
    assert_eq!(
        safe_file_name("\u{200B}\u{2028}", "\u{FEFF}", "xlsx"),
        "export.xlsx"
    );
}
