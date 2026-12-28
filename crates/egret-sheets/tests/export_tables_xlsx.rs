//! The rows of connected tables in the XLSX file of their sheet: in place as on the screen, and on
//! a worksheet of their own when they do not fit there. DB-gated; a fake streaming engine.

mod export_common;

use std::sync::atomic::Ordering;

use export_common::*;
use serde_json::{json, Value};

/// `n` rows of (id, region, secret), the secret starting with `tag`.
fn rows(tag: &str, n: usize) -> Vec<Vec<Value>> {
    (1..=n)
        .map(|i| vec![json!(i), json!("EU"), json!(format!("{tag}-{i}"))])
        .collect()
}

fn whole() -> Value {
    json!({ "format": "xlsx", "scope": "tab" })
}

fn part(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "format": "xlsx", "scope": "selection",
            "selection": { "r0": r0, "c0": c0, "r1": r1, "c1": c1 } })
}

/// The cells of `rows` in the rectangle, a missing one as an empty text.
fn at(rows: &[Vec<String>], r: usize, c: usize) -> &str {
    rows.get(r)
        .and_then(|row| row.get(c))
        .map_or("", String::as_str)
}

#[tokio::test]
async fn a_table_that_fits_its_place_is_complete_there() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 3));
    let cells = [
        (0, 0, "Title"),
        (2, 4, "beside"),
        (8, 1, "below"),
        (9, 1, "12"),
    ];
    let wb = f
        .sheet_with(
            &cells,
            vec![f.table_object("t1", "Orders", "orders", (2, 0), (3, 3))],
        )
        .await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    assert_eq!(sheets.len(), 1, "no worksheet is needed: {job}");
    let sheet = &sheets[0].1;
    assert_eq!(sheets[0].0, "Report");
    assert_eq!(sheet[2][..5], ["Orders", "", "", "", "beside"]);
    assert_eq!(sheet[3][..3], ["id", "region", "secret"]);
    assert_eq!(sheet[4][..3], ["1", "EU", "s-1"]);
    assert_eq!(sheet[6][..3], ["3", "EU", "s-3"]);
    assert_eq!(at(sheet, 0, 0), "Title");
    assert_eq!((at(sheet, 8, 1), at(sheet, 9, 1)), ("below", "12"));
    assert_eq!(notices(&job), [""; 0]);
    // Ten rows of the sheet itself and three of the table.
    assert_eq!(job["rows_written"], 13);
    let audited = f.exports_audited().await;
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0]["rows"], 13, "{audited:?}");
    assert_eq!(audited[0]["tables"], 1, "{audited:?}");
    assert_eq!(audited[0]["table_rows"], 3, "{audited:?}");
    assert!(!audited[0].to_string().contains("Orders"), "{audited:?}");
}

#[tokio::test]
async fn a_longer_table_has_all_its_rows_on_its_own_worksheet() {
    let f = fixture().await;
    f.engine.batch.store(7, Ordering::SeqCst);
    f.engine.set_rows_of("orders", None, rows("s", 1_234));
    let wb = f
        .sheet_with(
            &[(0, 0, "Title"), (6, 0, "Total")],
            vec![f.table_object("t1", "Orders", "orders", (1, 0), (3, 3))],
        )
        .await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    let names: Vec<&str> = sheets.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Report", "Orders"]);
    let sheet = &sheets[0].1;
    assert_eq!(
        sheet[1][0],
        "Orders: first 3 of 1,234 rows. All rows are on the sheet \"Orders\"."
    );
    assert_eq!(sheet[5][..3], ["3", "EU", "s-3"]);
    assert_eq!(sheet[6][..3], ["Total", "", ""], "C7 stays C7");
    let all = &sheets[1].1;
    assert_eq!(all.len(), 1_235);
    assert_eq!(all[0], ["id", "region", "secret"]);
    for i in [1, 3, 4, 7, 8, 1_234] {
        assert_eq!(all[i], [i.to_string(), "EU".into(), format!("s-{i}")]);
    }
    assert_eq!(notices(&job), [""; 0], "nothing is missing");
    assert_eq!(job["rows_written"], 7 + 1_234);
    assert_eq!(f.engine.calls().len(), 1, "one query for a table");
}

#[tokio::test]
async fn one_row_more_or_less_than_the_place_and_none() {
    let f = fixture().await;
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (3, 3))];
    let wb = f.sheet_with(&[], objects).await;
    for (n, worksheets, caption) in [
        (0, 1, "Orders"),
        (2, 1, "Orders"),
        (3, 1, "Orders"),
        (
            4,
            2,
            "Orders: first 3 of 4 rows. All rows are on the sheet \"Orders\".",
        ),
    ] {
        f.engine.set_rows_of("orders", None, rows("s", n));
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        let sheets = xlsx_sheets(&bytes);
        assert_eq!(sheets.len(), worksheets, "{n} rows");
        assert_eq!(sheets[0].1[0][0], caption, "{n} rows");
        assert_eq!(sheets[0].1[1][..3], ["id", "region", "secret"], "{n} rows");
        assert_eq!(sheets[0].1.len(), 2 + n.min(3), "{n} rows");
        assert_eq!(job["rows_written"], n, "{job}");
    }
}

#[tokio::test]
async fn a_wider_table_has_all_its_columns_on_its_own_worksheet() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 2));
    let wb = f
        .sheet_with(
            &[(1, 2, "beside")],
            vec![f.table_object("t1", "Orders", "orders", (0, 0), (5, 2))],
        )
        .await;
    let (_, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    assert_eq!(
        sheets[0].1[0][0],
        "Orders: first 2 of 3 columns. All columns are on the sheet \"Orders\"."
    );
    assert_eq!(sheets[0].1[1], ["id", "region", "beside"]);
    assert_eq!(sheets[0].1[2][..2], ["1", "EU"]);
    assert_eq!(sheets[1].1[2], ["2", "EU", "s-2"]);
}

#[tokio::test]
async fn every_table_is_read_as_the_person_who_exports() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", Some(f.a), rows("mine", 9));
    f.engine.set_rows_of("orders", Some(f.b), rows("masked", 2));
    f.engine.set_rows_of("stock", Some(f.a), rows("depot", 1));
    f.engine.set_rows_of("stock", Some(f.b), rows("open", 6));
    let objects = vec![
        f.table_object("t1", "Orders", "orders", (0, 0), (4, 3)),
        f.table_object("t2", "Stock", "stock", (0, 5), (4, 3)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    let (_, of_a) = f.exported(wb, &f.a_tok, whole()).await;
    let (_, of_b) = f.exported(wb, &f.b_tok, whole()).await;
    let calls = f.engine.calls();
    let who: Vec<_> = calls.iter().map(|c| c.viewer).collect();
    assert_eq!(who, [f.a, f.a, f.b, f.b]);
    let names = |b: &[u8]| -> Vec<String> { xlsx_sheets(b).into_iter().map(|s| s.0).collect() };
    assert_eq!(names(&of_a), ["Report", "Orders"]);
    assert_eq!(names(&of_b), ["Report", "Stock"]);
    let (a, b) = (xlsx_text(&of_a), xlsx_text(&of_b));
    assert!(a.contains("mine-9") && a.contains("depot-1"));
    assert!(!a.contains("masked") && !a.contains("open-"), "{a}");
    assert!(b.contains("masked-2") && b.contains("open-6"));
    assert!(!b.contains("mine-") && !b.contains("depot"), "{b}");
}

#[tokio::test]
async fn a_refused_table_gives_its_name_and_nothing_else() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("hidden", 9));
    f.engine.set_rows_of("stock", None, rows("open", 2));
    let mut orders = f.table_object("t1", "Orders", "orders", (1, 0), (4, 3));
    orders["columns"] = json!([{ "id": "secret", "label": "Salary", "width": 100 }]);
    let objects = vec![
        orders,
        f.table_object("t2", "Stock", "stock", (1, 5), (4, 3)),
    ];
    let wb = f.sheet_with(&[(0, 0, "Title")], objects).await;
    // Refused when the columns are asked for, and only when the rows are.
    for early in [true, false] {
        *f.engine.refused.lock().unwrap() = vec![("orders".into(), f.a, early)];
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        let sheets = xlsx_sheets(&bytes);
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].1[1][0], "Orders");
        for row in &sheets[0].1[2..] {
            assert_eq!(row[..5], [""; 5], "early {early}: {row:?}");
        }
        assert_eq!(sheets[0].1[3][5..], ["1", "EU", "open-1"]);
        let text = xlsx_text(&bytes);
        assert!(!text.contains("hidden") && !text.contains("Salary"));
        let told = notices(&job);
        assert_eq!(
            told,
            ["table_not_exported: The rows of \"Orders\" are not in this file: you do not have access to its source."]
        );
        assert_eq!(job["warnings"][0]["count"], Value::Null, "{job}");
        assert_eq!(job["rows_written"], 1 + 2, "{job}");
    }
}

#[tokio::test]
async fn an_engine_that_fails_halfway_fails_the_job_and_leaves_no_file() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 2));
    f.engine.set_rows_of("stock", None, rows("s", 2_000));
    *f.engine.only.lock().unwrap() = Some("stock".into());
    *f.engine.fail_with.lock().unwrap() = Some("Corrupt file s3://bucket/x".into());
    let objects = vec![
        f.table_object("t1", "Orders", "orders", (0, 0), (4, 3)),
        f.table_object("t2", "Stock", "stock", (0, 5), (4, 3)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    let id = f.start_ok(wb, "s1", &f.a_tok, whole()).await;
    let job = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "engine_error", "{job}");
    assert!(!job.to_string().contains("s3://"), "{job}");
    assert_eq!(left_behind(&f), 0);
    assert!(f.exports_audited().await.is_empty());
}

/// Files in the job directory.
fn left_behind(f: &Fixture) -> usize {
    std::fs::read_dir(&f.st.sheets.exports.temp_dir)
        .unwrap()
        .count()
}

#[tokio::test]
async fn a_cancel_during_the_second_table_stops_its_query_and_deletes_the_file() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 700));
    f.engine.set_rows_of("stock", None, rows("s", 2_000));
    *f.engine.only.lock().unwrap() = Some("stock".into());
    f.engine.stall.store(true, Ordering::SeqCst);
    let objects = vec![
        f.table_object("t1", "Orders", "orders", (0, 0), (4, 3)),
        f.table_object("t2", "Stock", "stock", (0, 5), (4, 3)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    let id = f.start_ok(wb, "s1", &f.a_tok, whole()).await;
    for _ in 0..500 {
        if f.engine.started.load(Ordering::SeqCst) == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let r = f.cancel(wb, id, &f.a_tok).await;
    assert_eq!(r.status, axum::http::StatusCode::NO_CONTENT);
    for _ in 0..500 {
        if f.engine.dropped_early.load(Ordering::SeqCst) == 1 && left_behind(&f) == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(f.engine.dropped_early.load(Ordering::SeqCst), 1);
    assert_eq!(left_behind(&f), 0);
    assert_eq!(f.job(wb, id, &f.a_tok).await.json()["state"], "cancelled");
}

#[tokio::test]
async fn the_row_limit_counts_the_sheet_and_then_the_tables() {
    let f = fixture().await;
    f.set_export_max_rows(1_000).await;
    f.engine.set_rows_of("orders", None, rows("o", 600));
    f.engine.set_rows_of("stock", None, rows("s", 600));
    f.engine.set_rows_of("late", None, rows("l", 2));
    let objects = vec![
        // Listed last, read first: the order is where they stand.
        f.table_object("t3", "Late", "late", (30, 0), (4, 3)),
        f.table_object("t2", "Stock", "stock", (0, 5), (4, 3)),
        f.table_object("t1", "Orders", "orders", (0, 0), (4, 3)),
    ];
    let wb = f.sheet_with(&[(9, 0, "typed")], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    assert_eq!(sheets[1].1.len(), 601, "the first table is whole");
    assert_eq!(sheets[2].1.len(), 391, "1,000 less 10 and 600");
    assert_eq!(
        sheets[0].1[0][5],
        "Stock: first 4 of the first 390 rows. They are on the sheet \"Stock\"."
    );
    assert_eq!(
        sheets[0].1[30][0],
        "Late: no rows, the row limit is reached."
    );
    assert_eq!(sheets[0].1[31][..3], ["id", "region", "secret"]);
    assert_eq!(sheets[0].1.len(), 32);
    assert_eq!(job["truncated"], true);
    assert_eq!(job["rows_written"], 1_000);
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["rows"], 1_000);
    assert_eq!(audited[0]["table_rows"], 990);
    let asked: Vec<usize> = f.engine.calls().iter().map(|c| c.max_rows).collect();
    assert_eq!(asked, [991, 391, 1], "one row past what may leave");

    // The sheet alone reaches the limit.
    let wb = f
        .sheet_with(
            &[(0, 7, "typed"), (1_200, 7, "cut")],
            vec![f.table_object("t1", "Orders", "orders", (0, 0), (4, 3))],
        )
        .await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert_eq!(job["truncated"], true);
    assert_eq!(job["rows_written"], 1_000);
    let text = xlsx_text(&bytes);
    assert!(!text.contains("o-1") && !text.contains("cut"));
}

#[tokio::test]
async fn a_selection_has_the_cells_selected_and_no_worksheet() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 900));
    let objects = vec![f.table_object("t1", "Orders", "orders", (2, 1), (10, 3))];
    let wb = f.sheet_with(&[(5, 0, "own")], objects).await;
    // Through the middle: the second and third row, two columns.
    let (job, bytes) = f.exported(wb, &f.a_tok, part(5, 0, 6, 2)).await;
    let sheets = xlsx_sheets(&bytes);
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].1[5], ["own", "2", "EU"]);
    assert_eq!(sheets[0].1[6], ["", "3", "EU"]);
    assert_eq!(sheets[0].1.len(), 7);
    assert!(!xlsx_text(&bytes).contains("s-2"), "outside the selection");
    assert_eq!(job["rows_written"], 2);
    assert_eq!(job["truncated"], false);
    assert_eq!(notices(&job), [""; 0]);
    let calls = f.engine.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].max_rows, 3,
        "no more rows than the selection needs"
    );

    // Its name and header only, then beside it: no rows are asked for.
    let (_, bytes) = f.exported(wb, &f.a_tok, part(2, 1, 3, 3)).await;
    assert_eq!(xlsx_sheets(&bytes)[0].1[2][1], "Orders");
    assert_eq!(xlsx_sheets(&bytes)[0].1[3][1..], ["id", "region", "secret"]);
    let (_, bytes) = f.exported(wb, &f.a_tok, part(0, 4, 20, 6)).await;
    assert!(!xlsx_text(&bytes).contains("Orders"));
    assert_eq!(f.engine.calls().len(), 1);
}

#[tokio::test]
async fn worksheets_have_names_excel_takes() {
    let f = fixture().await;
    let long = "A very long name of a table that goes on";
    let names = ["History", "Q1: [EU]/US", long, "Report"];
    let mut objects = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let table = format!("tab{i}");
        f.engine.set_rows_of(&table, None, rows("s", 3));
        let at = (0, 5 * i as u32);
        objects.push(f.table_object(&format!("t{i}"), name, &table, at, (1, 3)));
    }
    // The same first 31 characters as another, but for the case.
    f.engine.set_rows_of("other", None, rows("s", 3));
    let twin = format!("{} too", long.to_uppercase());
    objects.push(f.table_object("t9", &twin, "other", (9, 0), (1, 3)));
    let wb = f.sheet_with(&[], objects).await;
    let (_, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    let got: Vec<&str> = sheets.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(
        got,
        [
            "Report",
            "History_",
            "Q1_ _EU__US",
            "A very long name of a table tha",
            "Report (2)",
            "A VERY LONG NAME OF A TABLE (2)",
        ]
    );
    // The caption names the worksheet as it is called.
    assert_eq!(
        sheets[0].1[0][0],
        "History: first 1 of 3 rows. All rows are on the sheet \"History_\"."
    );
}

#[tokio::test]
async fn a_table_in_place_is_what_its_own_export_is() {
    let f = fixture().await;
    *f.engine.columns.lock().unwrap() = vec![
        col("id", "bigint"),
        col("day", "date"),
        col("at", "timestamp(3)"),
        col("big", "decimal(38,2)"),
        col("ok", "boolean"),
        col("note", "varchar"),
        col("rate", "double"),
    ];
    let row = |i: i64, note: &str, rate: Value| {
        vec![
            json!(i),
            json!("2026-03-01"),
            json!("2026-03-01 10:20:30.000"),
            json!("12345678901234567890.12"),
            json!(true),
            json!(note),
            rate,
        ]
    };
    let data = vec![
        row(1, "=1+1", json!("0.25")),
        row(2, "+84901234567", json!("NaN")),
        row(3, "00123", Value::Null),
    ];
    f.engine.set_rows_of("orders", None, data);
    let mut table = f.table_object("t1", "Orders", "orders", (2, 1), (3, 6));
    table["columns"] = json!([
        { "id": "ok", "hidden": true, "width": 90 },
        { "id": "rate", "label": "Rate", "width": 90, "format": { "kind": "percent", "decimals": 1 } } ]);
    table["order"] = json!(["note", "rate"]);
    table["sort"] = json!([{ "column": "id", "dir": "desc" }]);
    table["filters"] = json!([{ "column": "note", "op": "ne", "values": ["z"] }]);
    let wb = f.sheet_with(&[], vec![table]).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, whole()).await;
    let alone_job = f.wait(wb, id, &f.a_tok).await;
    let alone = f.file(wb, id, &f.a_tok).await.bytes;
    use calamine::{Reader, Xlsx};
    let cells = |b: &[u8]| {
        let mut book: Xlsx<_> = Xlsx::new(std::io::Cursor::new(b.to_vec())).unwrap();
        book.worksheet_range_at(0).unwrap().unwrap()
    };
    let (sheet, own) = (cells(&bytes), cells(&alone));
    for r in 0..4 {
        for c in 0..6 {
            let there = sheet.get_value((3 + r, 1 + c)).cloned().unwrap_or_default();
            let want = own.get_value((r, c)).cloned().unwrap_or_default();
            assert_eq!(there, want, "row {r} column {c}");
        }
    }
    assert_eq!(own.get_value((0, 0)).unwrap().to_string(), "note");
    assert_eq!(notices(&job), notices(&alone_job));
    let calls = f.engine.calls();
    assert_eq!(calls[0].sql, calls[1].sql, "the same view");
    assert_eq!(calls[0].params, calls[1].params);
}

#[tokio::test]
async fn a_table_is_read_at_the_snapshot_of_the_session() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 1));
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (4, 3))];
    let wb = f.sheet_with(&[], objects).await;
    let session = f.open(wb, "s1", &f.a_tok).await;
    f.engine.snap.store(8, Ordering::SeqCst);
    let mut body = whole();
    body["session"] = json!(session);
    let (job, _) = f.exported(wb, &f.a_tok, body).await;
    let sql = &f.engine.calls()[0].sql;
    assert!(sql.contains("FOR VERSION AS OF 7"), "{sql}");
    assert_eq!(notices(&job), [""; 0]);
}

/// #1375: the columns are not what they were at the snapshot, and this person may not see all.
#[tokio::test]
async fn a_refused_snapshot_gives_the_latest_data_and_the_file_says_so() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 1));
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (4, 3))];
    let wb = f.sheet_with(&[], objects).await;
    let session = f.open(wb, "s1", &f.a_tok).await;
    // A snapshot nobody can say the columns of.
    let mut claims = f.st.signer.decode(&session).unwrap();
    assert_eq!(claims.snaps.len(), 1);
    claims.snaps.values_mut().for_each(|s| *s = 5_000);
    let mut body = whole();
    body["session"] = json!(f.st.signer.encode(&claims));
    let (job, bytes) = f.exported(wb, &f.a_tok, body).await;
    let sql = &f.engine.calls()[0].sql;
    assert!(!sql.contains("AS OF 5000"), "{sql}");
    assert_eq!(
        xlsx_sheets(&bytes)[0].1[0][0],
        "Orders (latest data, not the data of when the sheet was opened)"
    );
    assert_eq!(
        notices(&job),
        ["table_latest_data: \"Orders\" has the latest data in this file: its data of when you opened the sheet, or of the last refresh, can no longer be read."]
    );
}

/// More cells in place than a file keeps: such a table is only on its worksheet.
#[tokio::test]
async fn tables_past_the_limit_of_cells_in_place_are_on_their_worksheets_only() {
    let f = fixture().await;
    let wide: Vec<_> = (0..250).map(|i| col(&format!("c{i}"), "bigint")).collect();
    *f.engine.columns.lock().unwrap() = wide;
    f.engine
        .set_rows_of("orders", None, vec![vec![json!(5); 250]; 500]);
    let objects = vec![
        f.table_object("t1", "One", "orders", (0, 0), (500, 250)),
        f.table_object("t2", "Two", "orders", (600, 0), (500, 250)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let sheets = xlsx_sheets(&bytes);
    let got: Vec<&str> = sheets.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(got, ["Report", "Two"]);
    assert_eq!(sheets[0].1[501][249], "5");
    assert_eq!(
        sheets[0].1[600][0],
        "Two: all 500 rows are on the sheet \"Two\"."
    );
    assert_eq!(sheets[0].1.len(), 602);
    assert_eq!(sheets[1].1.len(), 501);
    assert_eq!(notices(&job), [""; 0]);
}
