//! The rows of connected tables in the CSV file of their sheet: in place, and all of them when the
//! table can run on below its place. DB-gated; a fake streaming engine.

mod export_common;

use std::sync::atomic::Ordering;

use export_common::*;
use serde_json::{json, Value};

fn rows(tag: &str, n: usize) -> Vec<Vec<Value>> {
    (1..=n)
        .map(|i| vec![json!(i), json!("EU"), json!(format!("{tag}-{i}"))])
        .collect()
}

fn whole() -> Value {
    json!({ "format": "csv", "scope": "tab" })
}

fn part(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "format": "csv", "scope": "selection",
            "selection": { "r0": r0, "c0": c0, "r1": r1, "c1": c1 } })
}

fn first_rows(name: &str, n: &str) -> String {
    format!("table_rows_not_exported: The file has the first {n} rows of \"{name}\". For all rows, export the sheet as Excel or download the table by itself.")
}

#[tokio::test]
async fn a_table_that_fits_is_in_place() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 2));
    let cells = [(0, 0, "Title"), (2, 4, "beside"), (8, 1, "below")];
    let objects = vec![f.table_object("t1", "Orders", "orders", (1, 0), (3, 3))];
    let wb = f.sheet_with(&cells, objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert_eq!(
        csv_lines(&bytes),
        [
            "A,B,C,D,E",
            "Title,,,,",
            "Orders,,,,",
            "id,region,secret,,beside",
            "1,EU,s-1,,",
            "2,EU,s-2,,",
            ",,,,",
            ",,,,",
            ",,,,",
            ",below,,,",
        ]
    );
    assert_eq!(notices(&job), [""; 0]);
    assert_eq!(job["rows_written"], 9 + 2);
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["rows"], 11, "{audited:?}");
    assert_eq!(audited[0]["tables"], 1);
    assert_eq!(audited[0]["table_rows"], 2);
    assert_eq!(audited[0]["columns"], 5);
}

#[tokio::test]
async fn a_table_with_nothing_below_runs_on() {
    let f = fixture().await;
    f.engine.batch.store(7, Ordering::SeqCst);
    f.engine.set_rows_of("orders", None, rows("s", 1_234));
    let cells = [(0, 0, "Title"), (1, 4, "beside"), (20, 4, "far beside")];
    let objects = vec![f.table_object("t1", "Orders", "orders", (1, 0), (3, 3))];
    let wb = f.sheet_with(&cells, objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let lines = csv_lines(&bytes);
    assert_eq!(lines.len(), 1 + 3 + 1_234);
    assert_eq!(lines[2], "Orders,,,,beside");
    for i in 1..=1_234 {
        let beside = if i == 18 { "far beside" } else { "" };
        assert_eq!(lines[3 + i], format!("{i},EU,s-{i},,{beside}"));
    }
    assert_eq!(notices(&job), [""; 0], "all rows are there");
    assert_eq!(f.engine.calls().len(), 1, "one query");
    assert_eq!(job["rows_written"], 21 + 1_234);
}

/// Cells beside a table that go further down than its last row.
#[tokio::test]
async fn cells_beside_a_table_that_runs_on_stay_on_their_rows() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 5));
    let cells = [(4, 4, "x"), (9, 4, "last")];
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (1, 3))];
    let wb = f.sheet_with(&cells, objects).await;
    let (_, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let lines = csv_lines(&bytes);
    assert_eq!(lines[5], "3,EU,s-3,,x");
    assert_eq!(lines[7], "5,EU,s-5,,");
    assert_eq!(lines[8..], [",,,,", ",,,,", ",,,,last"]);
}

/// Each thing that is in the way of a table running on, by itself.
#[tokio::test]
async fn with_something_below_it_a_table_has_only_its_first_rows() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 40));
    f.engine.set_rows_of("stock", None, rows("d", 2));
    let orders = || f.table_object("t1", "Orders", "orders", (0, 0), (3, 3));
    let pivot = json!({ "type": "pivot", "id": "p1", "name": "By region", "anchor": { "r": 30, "c": 1 },
        "viz": Fixture::pivot_tab("p", "t1")["viz"] });
    type Case<'a> = (&'a str, Vec<(u32, u32, &'a str)>, Vec<Value>);
    let cases: Vec<Case> = vec![
        ("a filled cell", vec![(30, 2, "Total")], vec![orders()]),
        (
            "another table",
            vec![],
            vec![
                orders(),
                f.table_object("t2", "Stock", "stock", (30, 2), (4, 3)),
            ],
        ),
        ("a pivot", vec![], vec![orders(), pivot]),
    ];
    for (what, cells, objects) in cases {
        let wb = f.sheet_with(&cells, objects).await;
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        let lines = csv_lines(&bytes);
        assert!(
            lines[1].starts_with("Orders: first 3 rows,"),
            "{what}: {lines:?}"
        );
        assert!(lines[5].starts_with("3,EU,s-3"), "{what}: {lines:?}");
        assert!(
            lines.get(6).is_none_or(|l| l.starts_with(",,")),
            "{what}: {lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("s-4")), "{what}");
        assert!(
            notices(&job).contains(&first_rows("Orders", "3")),
            "{what}: {job}"
        );
        let codes = job["warnings"].as_array().unwrap();
        let mine = codes
            .iter()
            .find(|w| w["code"] == "table_rows_not_exported");
        assert_eq!(mine.unwrap()["count"], 3, "{what}");
        assert_eq!(job["truncated"], false, "it is not the row limit: {what}");
        assert!(!job["warnings"].to_string().contains("40"), "{what}");
    }
    // Blank cells below, and filled ones in other columns, are in nobody's way.
    let wb = f
        .sheet_with(&[(30, 3, "beside"), (31, 0, "")], vec![orders()])
        .await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert!(csv_lines(&bytes).iter().any(|l| l.starts_with("40,EU")));
    assert_eq!(notices(&job), [""; 0]);
}

#[tokio::test]
async fn two_tables_that_are_too_long_have_their_first_rows_each() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("o", 40));
    f.engine.set_rows_of("stock", None, rows("s", 40));
    let objects = vec![
        f.table_object("t1", "Orders", "orders", (0, 0), (3, 3)),
        f.table_object("t2", "Stock", "stock", (0, 4), (2, 3)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert_eq!(
        csv_lines(&bytes),
        [
            "A,B,C,D,E,F,G",
            "Orders: first 3 rows,,,,Stock: first 2 rows,,",
            "id,region,secret,,id,region,secret",
            "1,EU,o-1,,1,EU,s-1",
            "2,EU,o-2,,2,EU,s-2",
            "3,EU,o-3,,,,",
        ]
    );
    assert_eq!(
        notices(&job),
        [first_rows("Orders", "3"), first_rows("Stock", "2")]
    );
    assert_eq!(job["rows_written"], 5);
    // One of them fits: the other runs on, whichever stands first.
    for (short, long) in [("orders", "stock"), ("stock", "orders")] {
        f.engine.set_rows_of(short, None, rows("a", 1));
        f.engine.set_rows_of(long, None, rows("b", 40));
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        assert_eq!(csv_lines(&bytes).len(), 1 + 2 + 40, "{long}");
        assert_eq!(notices(&job), [""; 0], "{long}");
    }
}

#[tokio::test]
async fn a_wider_table_has_all_its_columns_when_nothing_is_beside_it() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 3));
    let table = || f.table_object("t1", "Orders", "orders", (0, 0), (2, 2));
    let wb = f.sheet_with(&[], vec![table()]).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert_eq!(
        csv_lines(&bytes),
        [
            "A,B,C",
            "Orders,,",
            "id,region,secret",
            "1,EU,s-1",
            "2,EU,s-2",
            "3,EU,s-3"
        ]
    );
    assert_eq!(notices(&job), [""; 0]);
    // Beside its rows, also those below its place.
    for row in [1, 60] {
        let wb = f.sheet_with(&[(row, 4, "beside")], vec![table()]).await;
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        let lines = csv_lines(&bytes);
        assert!(!lines.iter().any(|l| l.contains("s-1")), "{lines:?}");
        assert_eq!(lines[3], "1,EU,,,");
        assert_eq!(lines[5], "3,EU,,,", "it still runs on");
        assert_eq!(
            notices(&job),
            ["table_rows_not_exported: The file has the first 2 of 3 columns of \"Orders\". For all columns, export the sheet as Excel or download the table by itself."]
        );
        assert_eq!(job["warnings"][0]["count"], 3);
    }
}

#[tokio::test]
async fn every_table_is_read_as_the_person_who_exports() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", Some(f.a), rows("mine", 9));
    f.engine.set_rows_of("orders", Some(f.b), rows("masked", 2));
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (4, 3))];
    let wb = f.sheet_with(&[], objects).await;
    let (_, of_a) = f.exported(wb, &f.a_tok, whole()).await;
    let (_, of_b) = f.exported(wb, &f.b_tok, whole()).await;
    let who: Vec<_> = f.engine.calls().iter().map(|c| c.viewer).collect();
    assert_eq!(who, [f.a, f.b]);
    assert_eq!(csv_lines(&of_a).len(), 12);
    assert_eq!(csv_lines(&of_b)[3..], ["1,EU,masked-1", "2,EU,masked-2"]);
}

#[tokio::test]
async fn a_refused_table_gives_its_name_and_nothing_else() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("hidden", 9));
    f.engine.set_rows_of("stock", None, rows("open", 6));
    let objects = vec![
        f.table_object("t1", "Orders", "orders", (0, 0), (4, 3)),
        f.table_object("t2", "Stock", "stock", (0, 4), (4, 3)),
    ];
    let wb = f.sheet_with(&[], objects).await;
    for early in [true, false] {
        *f.engine.refused.lock().unwrap() = vec![("orders".into(), f.a, early)];
        let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
        let lines = csv_lines(&bytes);
        assert_eq!(lines[1], "Orders,,,,Stock,,");
        assert_eq!(lines[2], ",,,,id,region,secret");
        assert_eq!(lines[8], ",,,,6,EU,open-6", "the other one runs on");
        assert_eq!(lines.len(), 9);
        assert_eq!(
            notices(&job),
            ["table_not_exported: The rows of \"Orders\" are not in this file: you do not have access to its source."],
            "early {early}"
        );
        assert_eq!(job["rows_written"], 6, "early {early}: {job}");
    }
}

#[tokio::test]
async fn the_row_limit_cuts_a_table_that_runs_on() {
    let f = fixture().await;
    f.set_export_max_rows(1_000).await;
    f.engine.set_rows_of("orders", None, rows("o", 1_500));
    let objects = vec![f.table_object("t1", "Orders", "orders", (2, 0), (4, 3))];
    let wb = f.sheet_with(&[(1, 0, "Title")], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let lines = csv_lines(&bytes);
    assert_eq!(lines.len(), 1 + 4 + 998);
    assert_eq!(lines[1002], "998,EU,o-998");
    assert_eq!(job["truncated"], true);
    assert_eq!(job["rows_written"], 1_000);
    assert_eq!(notices(&job), [""; 0], "`truncated` says it");
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["rows"], 1_000);
    assert_eq!(audited[0]["table_rows"], 998);
    assert_eq!(f.engine.calls()[0].max_rows, 999);
}

/// More cells of tables than a file keeps in memory: a table that does not fit has its name and its
/// header, and one after it that does fit has its rows.
#[tokio::test]
async fn tables_past_the_limit_of_cells_have_no_rows() {
    let f = fixture().await;
    let wide: Vec<_> = (0..250).map(|i| col(&format!("c{i}"), "bigint")).collect();
    *f.engine.columns.lock().unwrap() = wide;
    f.engine
        .set_rows_of("orders", None, vec![vec![json!(5); 250]; 500]);
    let objects = vec![
        f.table_object("t1", "One", "orders", (0, 0), (500, 250)),
        f.table_object("t2", "Two", "orders", (600, 0), (500, 250)),
        f.table_object("t3", "Three", "orders", (1200, 0), (10, 250)),
    ];
    let wb = f.sheet_with(&[(1300, 0, "end")], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let lines = csv_lines(&bytes);
    assert!(lines[502].starts_with("5,5,"), "the last row of the first");
    assert!(lines[601].starts_with("Two: rows not in this file"));
    assert!(lines[602].starts_with("c0,c1,"));
    assert!(lines[603].starts_with(",,"), "{}", &lines[603][..20]);
    assert!(lines[1203].starts_with("5,5,"));
    let too_many = "table_rows_not_exported: The file has no rows of \"Two\": there are too many cells of tables. For all rows, export the sheet as Excel or download the table by itself.";
    assert_eq!(
        notices(&job),
        [too_many.to_string(), first_rows("Three", "10")]
    );
    assert_eq!(job["rows_written"], 1301 + 510);
}

#[tokio::test]
async fn a_selection_has_the_cells_selected() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 900));
    let objects = vec![f.table_object("t1", "Orders", "orders", (2, 1), (10, 3))];
    let wb = f.sheet_with(&[(5, 0, "own")], objects).await;
    let (job, bytes) = f.exported(wb, &f.a_tok, part(5, 0, 6, 2)).await;
    assert_eq!(csv_lines(&bytes), ["A,B,C", "own,2,EU", ",3,EU"]);
    assert_eq!(job["rows_written"], 2);
    assert_eq!(notices(&job), [""; 0]);
    let (_, bytes) = f.exported(wb, &f.a_tok, part(2, 2, 4, 3)).await;
    assert_eq!(csv_lines(&bytes), ["C,D", ",", "region,secret", "EU,s-1"]);
    let calls = f.engine.calls();
    assert_eq!(calls.len(), 2);
    let (_, bytes) = f.exported(wb, &f.a_tok, part(0, 4, 3, 5)).await;
    assert_eq!(csv_lines(&bytes), ["E,F", ",", ",", ",", ","]);
    assert_eq!(f.engine.calls().len(), 2, "beside it: no query");
}

/// Text of a table is text: a phone number keeps its `+`, and nothing runs as a formula.
#[tokio::test]
async fn cells_are_what_the_tables_own_export_has() {
    let f = fixture().await;
    let texts = [
        "+84901234567",
        "=1+1",
        "-5",
        "nan",
        "00123",
        "a,\"b\"",
        "@x",
    ];
    let data: Vec<Vec<Value>> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| vec![json!(-(i as i64)), json!(t), Value::Null])
        .collect();
    f.engine.set_rows_of("orders", None, data);
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (3, 3))];
    let wb = f.sheet_with(&[], objects).await;
    let (_, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, whole()).await;
    f.wait(wb, id, &f.a_tok).await;
    let alone = csv_lines(&f.file(wb, id, &f.a_tok).await.bytes);
    assert_eq!(csv_lines(&bytes)[2..], alone[..]);
    assert_eq!(alone[1], "0,'+84901234567,");
}

/// The sheet's own text too.
#[tokio::test]
async fn typed_text_stays_text() {
    let f = fixture().await;
    let cells = [(0, 0, "'+84901234567"), (0, 1, "'-5"), (0, 2, "-5")];
    let wb = f.sheet_with(&cells, vec![]).await;
    let (_, bytes) = f.exported(wb, &f.a_tok, whole()).await;
    assert_eq!(csv_lines(&bytes)[1], "'+84901234567,'-5,-5");
}

#[tokio::test]
async fn a_cancel_stops_the_query_and_deletes_the_file() {
    let f = fixture().await;
    f.engine.set_rows_of("orders", None, rows("s", 2_000));
    f.engine.stall.store(true, Ordering::SeqCst);
    let objects = vec![f.table_object("t1", "Orders", "orders", (0, 0), (4, 3))];
    let wb = f.sheet_with(&[], objects).await;
    let id = f.start_ok(wb, "s1", &f.a_tok, whole()).await;
    let left = || {
        let dir = std::fs::read_dir(&f.st.sheets.exports.temp_dir).unwrap();
        dir.count()
    };
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(10));
    for _ in 0..500 {
        if f.engine.started.load(Ordering::SeqCst) == 1 && left() == 1 {
            break;
        }
        pause().await;
    }
    f.cancel(wb, id, &f.a_tok).await;
    for _ in 0..500 {
        if f.engine.dropped_early.load(Ordering::SeqCst) == 1 && left() == 0 {
            break;
        }
        pause().await;
    }
    assert_eq!(f.engine.dropped_early.load(Ordering::SeqCst), 1);
    assert_eq!(left(), 0);
}
